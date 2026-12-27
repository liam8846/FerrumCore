use axum::http::HeaderValue;
use serde_json::json;

use super::*;
use crate::fixtures::{ENABLED, ids, json, local, post, probe, start};

mod deadlines;

proptest::proptest! {
    #[test]
    fn distributed_limits_and_service_queue_consume_one_budget(ms in 0u64..30000) {
        let start = Instant::now();
        let deadline = start + Duration::from_millis(ms);
        let until = queue_until(start, deadline);
        proptest::prop_assert_eq!(until - start, Duration::from_millis(ms.min(100)));
        proptest::prop_assert_eq!(queue_until(start, until), until);
    }
}

#[tokio::test]
async fn missing_duplicate_or_external_hosts_never_reach_handlers() {
    let service = start("").await;
    let allowed = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    for value in [
        "bad.example",
        "localhost:0",
        "127.0.0.1:65536",
        "localhost:+5",
        "u@localhost",
        "[::1]",
    ] {
        let mut request = probe();
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_static(value));
        assert_eq!(
            service.gate.respond(request, ids(), local()).await.status(),
            400
        );
    }
    let mut request = probe();
    request
        .headers_mut()
        .append(header::HOST, HeaderValue::from_static("localhost"));
    assert!(valid_host(&request, &allowed).is_none());
    request.headers_mut().remove(header::HOST);
    assert!(valid_host(&request, &allowed).is_none());
    request
        .headers_mut()
        .insert(header::HOST, HeaderValue::from_static("127.0.0.1:3000"));
    assert_eq!(
        valid_host(&request, &allowed),
        Some("127.0.0.1:3000".to_owned())
    );
    *request.uri_mut() = "http://example.invalid/health/live"
        .parse()
        .expect("絕對網址");
    assert!(valid_host(&request, &allowed).is_none());
}

#[tokio::test(start_paused = true)]
async fn interrupted_mutation_keeps_the_first_result_unknown_code() {
    use crate::fixtures::{PATH, descriptor, settings};
    use crate::{Application, Endpoint, HttpMethod, Reply, service::Service};
    let route = Endpoint::public_json_with_context(
        HttpMethod::Post,
        "demo.write",
        PATH,
        |ctx, _: serde_json::Value| async move {
            ctx.mark_mutation(ferrum_error::error_code!("demo.result_unknown"));
            ctx.mark_mutation(ferrum_error::error_code!("demo.other"));
            std::future::pending::<Result<Reply<bool>, crate::ApiError>>().await
        },
    )
    .expect("寫入路由");
    let app = Application::default()
        .register(descriptor(), [route])
        .expect("測試應用");
    let service = Service::start(app, settings(ENABLED))
        .await
        .expect("啟動服務");
    let response = service.gate.respond(post("{}"), ids(), local()).await;
    assert_eq!(response.status(), 503);
    assert!(!response.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        json(response).await.get("code"),
        Some(&json!("demo.result_unknown"))
    );
}

struct Pending;

#[tokio::test(start_paused = true)]
async fn rate_rejection_closes_unread_post_but_preserves_normal_reuse() {
    let service = start(&format!(
        "[http]\nper_ip_rate_per_sec=128\nper_ip_burst=256\n{ENABLED}"
    ))
    .await;
    let gate = &service.gate;
    let success = gate.respond(post(r#"{"value":1}"#), ids(), local()).await;
    assert_eq!(success.status(), 200);
    assert!(!success.headers().contains_key(header::CONNECTION));
    for _ in 1..256 {
        assert_eq!(
            gate.respond(post(r#"{"value":1}"#), ids(), local())
                .await
                .status(),
            200
        );
    }
    let rejected = gate.respond(post(Body::new(Pending)), ids(), local()).await;
    assert_eq!(rejected.status(), 429);
    assert_eq!(
        rejected.headers().get(header::CONNECTION),
        Some(&HeaderValue::from_static("close"))
    );
    let empty = gate.respond(post("{}"), ids(), local()).await;
    assert_eq!(empty.status(), 429);
    assert!(!empty.headers().contains_key(header::CONNECTION));
    assert_eq!(gate.respond(probe(), ids(), local()).await.status(), 200);
}

impl hyper::body::Body for Pending {
    type Data = hyper::body::Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Pending
    }
}

#[tokio::test(start_paused = true)]
async fn slow_body_uses_remaining_request_budget_and_releases_capacity() {
    let service = start(&format!(
        "[runtime]\nrequest_timeout='150ms'\nmax_in_flight=1\n{ENABLED}"
    ))
    .await;
    let gate = &service.gate;
    let permit = gate.running.acquire().await.expect("佔用名額");
    let arrival = Instant::now();
    let release = async {
        tokio::time::sleep(Duration::from_millis(80)).await;
        drop(permit);
    };
    let (response, ()) = tokio::join!(
        gate.respond(post(Body::new(Pending)), ids(), local()),
        release
    );
    assert_eq!(response.status(), 504);
    assert_eq!(arrival.elapsed(), Duration::from_millis(150));
    assert_eq!(gate.respond(probe(), ids(), local()).await.status(), 200);
}

#[tokio::test(start_paused = true)]
async fn retiring_generation_cancels_pending_bodies_before_its_deadline() {
    let mut service = start(&format!("[runtime]\ndrain_timeout='100ms'\n{ENABLED}")).await;
    let gate = Arc::clone(&service.gate);
    let incoming = gate.respond(post(Body::new(Pending)), ids(), local());
    let end = async {
        tokio::task::yield_now().await;
        service.shutdown().await
    };
    let arrival = Instant::now();
    let (response, result) = tokio::join!(biased;incoming,end);
    result.expect("取消後排空");
    assert_eq!(response.status(), 503);
    assert_eq!(arrival.elapsed(), Duration::from_millis(50));
}

#[tokio::test]
async fn admission_rejects_unsafe_inputs_before_the_handler() {
    let service = start(ENABLED).await;
    for (name, value, status) in [
        ("origin", "https://external.invalid", 403),
        ("content-encoding", "gzip", 415),
        ("content-length", "invalid", 400),
        ("content-length", "16385", 413),
    ] {
        let mut request = post(r#"{"value":1}"#);
        request
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
        let response = service.gate.respond(request, ids(), local()).await;
        assert_eq!(response.status(), status);
        assert_eq!(
            response
                .headers()
                .get("x-content-type-options")
                .expect("安全標頭"),
            "nosniff"
        );
        assert_eq!(
            response.headers().get("x-request-id").expect("識別碼"),
            &ids().request_id()
        );
        let body = json(response).await;
        assert_eq!(body.get("trace_id"), Some(&json!(ids().trace_id())));
    }
    let body = " ".repeat(crate::endpoint::BODY_LIMIT + 1);
    let response = service.gate.respond(post(body), ids(), local()).await;
    assert_eq!(response.status(), 413);
}

#[tokio::test(start_paused = true)]
async fn full_queue_rejects_immediately_and_capacity_recovers_after_timeout() {
    let service = start("[runtime]\nmax_in_flight=1").await;
    let gate = &service.gate;
    let running = gate.running.acquire().await.expect("佔用唯一名額");
    let waiting = gate.waiting.acquire_many(33).await.expect("佔滿佇列");
    let start = Instant::now();
    assert_eq!(gate.respond(probe(), ids(), local()).await.status(), 503);
    assert!(start.elapsed().is_zero());
    drop(waiting);
    assert_eq!(gate.respond(probe(), ids(), local()).await.status(), 503);
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    drop(running);
    assert_eq!(gate.respond(probe(), ids(), local()).await.status(), 200);
    assert_eq!(gate.waiting.available_permits(), 33);
    assert_eq!(gate.running.available_permits(), 1);
}

#[tokio::test(start_paused = true)]
async fn rate_is_separate_from_capacity_and_refills_at_a_bounded_rate() {
    let service = start(ENABLED).await;
    for i in 0..256u16 {
        assert_eq!(
            service
                .gate
                .respond(
                    post(r#"{"value":1}"#),
                    ids(),
                    IpAddr::from([192, 0, 2, (i / 32) as u8])
                )
                .await
                .status(),
            200
        );
    }
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        429
    );
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        200
    );
    tokio::time::advance(Duration::from_millis(8)).await;
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        200
    );
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        429
    );
}

#[tokio::test(start_paused = true)]
async fn unknown_endpoint_consumes_small_body_and_bounds_pending_wait() {
    let service = start("").await;
    let response = service.gate.respond(post("{}"), ids(), local()).await;
    assert_eq!(response.status(), 404);
    assert!(!response.headers().contains_key(header::CONNECTION));
    let mut request = post("{}");
    request
        .headers_mut()
        .insert(header::EXPECT, HeaderValue::from_static("100-continue"));
    let response = service.gate.respond(request, ids(), local()).await;
    assert_eq!(response.status(), 404);
    assert_eq!(
        response.headers().get(header::CONNECTION),
        Some(&HeaderValue::from_static("close"))
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_keeps_only_drained_connections_reusable() {
    let service = start(&format!("[http]\nrate_limit_burst=1\n{ENABLED}")).await;
    let first = service
        .gate
        .respond(post(r#"{"value":1}"#), ids(), IpAddr::from([192, 0, 2, 1]))
        .await;
    assert_eq!(first.status(), 200);
    let mut waiting = post("{}");
    waiting
        .headers_mut()
        .insert(header::EXPECT, HeaderValue::from_static("100-continue"));
    for (request, close) in [
        (post("{}"), false),
        (waiting, true),
        (post(" ".repeat(1025)), true),
    ] {
        let reply = service.gate.respond(request, ids(), local()).await;
        assert_eq!(reply.status(), 429);
        assert_eq!(reply.headers().contains_key(header::CONNECTION), close);
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_waiters_releases_admission_permits() {
    let service = start("[runtime]\nmax_in_flight=1").await;
    let gate = &service.gate;
    let _running = gate.running.acquire().await.expect("佔用唯一名額");
    assert!(
        tokio::time::timeout(
            Duration::from_millis(10),
            gate.respond(probe(), ids(), local())
        )
        .await
        .is_err()
    );
    assert_eq!(gate.waiting.available_permits(), 33);
}

#[tokio::test]
async fn proxy_domain_cors_and_hsts_headers_work_together() {
    let config = "[http]\nallowed_hosts=['api.example.com']\ntrusted_proxies=['127.0.0.1/32']\nallowed_origins=['https://app.example.com']\n[modules.demo]\nenabled=true";
    let service = start(config).await;
    let preflight = Request::options(crate::fixtures::PATH)
        .header(header::HOST, "api.example.com")
        .header(header::ORIGIN, "https://app.example.com")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .expect("預檢請求");
    let reply = service.gate.respond(preflight, ids(), local()).await;
    assert_eq!(reply.status(), 204);
    assert_eq!(
        reply.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some(&HeaderValue::from_static("https://app.example.com"))
    );
    assert_eq!(
        reply.headers().get(header::ACCESS_CONTROL_ALLOW_METHODS),
        Some(&HeaderValue::from_static("POST"))
    );
    let mut request = post(r#"{"value":3}"#);
    let headers = request.headers_mut();
    headers.insert(header::HOST, HeaderValue::from_static("api.example.com"));
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://app.example.com"),
    );
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
    let reply = service.gate.respond(request, ids(), local()).await;
    assert_eq!(reply.status(), 200);
    assert!(
        reply
            .headers()
            .contains_key(header::STRICT_TRANSPORT_SECURITY)
    );
    assert_eq!(
        reply.headers().get(header::X_FRAME_OPTIONS),
        Some(&HeaderValue::from_static("DENY"))
    );
    assert_eq!(
        reply.headers().get(header::REFERRER_POLICY),
        Some(&HeaderValue::from_static("no-referrer"))
    );
    assert_eq!(json(reply).await, json!(3));
}

#[tokio::test(start_paused = true)]
async fn rate_limit_settings_apply_and_clamp_on_hot_reload() {
    let mut service = start(&format!(
        "[http]\nrate_limit_per_sec=2\nrate_limit_burst=3\n{ENABLED}"
    ))
    .await;
    for _ in 0..3 {
        assert_eq!(
            service
                .gate
                .respond(post(r#"{"value":1}"#), ids(), local())
                .await
                .status(),
            200
        );
    }
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        429
    );
    tokio::time::advance(Duration::from_millis(500)).await;
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        200
    );
    service
        .reload(crate::fixtures::settings(&format!(
            "[http]\nrate_limit_per_sec=1\nrate_limit_burst=1\n{ENABLED}"
        )))
        .await
        .expect("熱重載成功");
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        200
    );
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        429
    );
}
