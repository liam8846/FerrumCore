use super::*;
use crate::fixtures::{ENABLED, PATH, application, ids, json, local, post, probe, settings, start};
use crate::service::Service;

struct SmallPending;

impl hyper::body::Body for SmallPending {
    type Data = hyper::body::Bytes;
    type Error = std::convert::Infallible;

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::SizeHint::with_exact(1)
    }

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Pending
    }
}

#[tokio::test(start_paused = true)]
async fn rejected_bodies_respect_the_earlier_deadline() {
    for ms in [1, 5, 10, 5000] {
        for quota in ["per_ip_burst", "rate_limit_burst", "preflight_burst"] {
            let service = start(&format!("runtime.request_timeout='{ms}ms'\n[http]\nallowed_origins=['https://app.example.com']\n{quota}=1\n{ENABLED}")).await;
            let request = if quota == "preflight_burst" {
                preflight
            } else {
                echo
            };
            let gate = &service.gate;
            assert!(
                gate.respond(request(), ids(), local())
                    .await
                    .status()
                    .is_success()
            );
            let pending = request().map(|_| Body::new(SmallPending));
            let now = Instant::now();
            let result = gate.respond(pending, ids(), local()).await;
            assert_eq!(result.status(), 429);
            assert!(result.headers().contains_key(header::CONNECTION));
            assert_eq!(now.elapsed(), Duration::from_millis(ms.min(10)));
            let drained = gate.respond(request(), ids(), local()).await;
            assert_eq!(drained.status(), 429);
            assert!(!drained.headers().contains_key(header::CONNECTION));
        }
    }
    assert!(!drain_limited(echo(), Instant::now()).await);
}

fn echo() -> Request<Body> {
    post(r#"{"value":1}"#)
}

fn other() -> IpAddr {
    IpAddr::from([192, 0, 2, 9])
}

#[tokio::test(start_paused = true)]
async fn default_burst_is_shared_across_mapped_addresses_and_preserves_global_tokens() {
    let app = application();
    let stats = app.rate_limit_stats();
    let service = Service::start(app, settings(ENABLED))
        .await
        .expect("啟動服務");
    let gate = &service.gate;
    for _ in 0..32 {
        assert_eq!(gate.respond(echo(), ids(), local()).await.status(), 200);
    }
    let mapped = "::ffff:127.0.0.1".parse().expect("映射位址");
    let mut fake = echo();
    fake.headers_mut().insert(
        "x-forwarded-for",
        header::HeaderValue::from_static("192.0.2.55"),
    );
    let denied = gate.respond(fake, ids(), mapped).await;
    assert_eq!(denied.status(), 429);
    assert_eq!(
        denied.headers().get(header::RETRY_AFTER),
        Some(&header::HeaderValue::from_static("1"))
    );
    assert_eq!(
        json(denied).await.get("code"),
        Some(&serde_json::json!("http.rate_limited"))
    );
    assert_eq!(gate.respond(probe(), ids(), local()).await.status(), 200);
    for n in 1..=7 {
        for _ in 0..32 {
            assert_eq!(
                gate.respond(echo(), ids(), IpAddr::from([192, 0, 2, n]))
                    .await
                    .status(),
                200
            );
        }
    }
    assert_eq!(gate.respond(echo(), ids(), other()).await.status(), 429);
    assert_eq!((stats.per_ip(), stats.global(), stats.sources()), (1, 1, 9));
    tokio::time::advance(Duration::from_micros(62_500)).await;
    assert_eq!(gate.respond(echo(), ids(), local()).await.status(), 200);
    assert_eq!(gate.respond(echo(), ids(), local()).await.status(), 429);
}

#[tokio::test(start_paused = true)]
async fn capacity_rejects_new_sources_until_idle_and_fully_refilled() {
    let config = format!(
        "[http]\nper_ip_capacity=1\nper_ip_idle_secs=1\nper_ip_rate_per_sec=1\nper_ip_burst=3\n{ENABLED}"
    );
    let mut service = start(&config).await;
    for _ in 0..2 {
        assert_eq!(
            service.gate.respond(echo(), ids(), local()).await.status(),
            200
        );
    }
    assert!(matches!(
        service.reload(settings(ENABLED)).await,
        Err(crate::ServerError::RestartRequired)
    ));
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), other()).await.status(),
        503
    );
    assert_eq!(
        service.gate.respond(probe(), ids(), other()).await.status(),
        200
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), other()).await.status(),
        200
    );
    assert_eq!(
        service.gate.respond(echo(), ids(), local()).await.status(),
        503
    );
    assert_eq!(
        service.gate.respond(echo(), ids(), other()).await.status(),
        200
    );
}

fn preflight() -> Request<Body> {
    Request::options(PATH)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "https://app.example.com")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .expect("預檢請求")
}

#[tokio::test(start_paused = true)]
async fn preflight_uses_source_and_independent_shared_budget() {
    let app = application();
    let stats = app.rate_limit_stats();
    let config = format!(
        "[http]\nallowed_origins=['https://app.example.com']\npreflight_burst=1\nrate_limit_burst=1\n{ENABLED}"
    );
    let service = Service::start(app, settings(&config)).await.expect("服務");
    let gate = &service.gate;
    assert_eq!(
        gate.respond(preflight(), ids(), local()).await.status(),
        204
    );
    let denied = gate.respond(preflight(), ids(), other()).await;
    assert_eq!(denied.status(), 429);
    assert!(
        denied
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
    );
    assert_eq!(gate.respond(echo(), ids(), local()).await.status(), 429);
    assert_eq!(gate.respond(echo(), ids(), other()).await.status(), 429);
    assert_eq!(
        gate.respond(echo(), ids(), IpAddr::from([192, 0, 2, 33]))
            .await
            .status(),
        200
    );
    assert_eq!(
        (stats.per_ip(), stats.preflight(), stats.global()),
        (2, 1, 0)
    );
}

#[tokio::test(start_paused = true)]
async fn trusted_proxy_resolves_sources_and_falls_back_on_malformed_forwarding() {
    let app = application();
    let stats = app.rate_limit_stats();
    let config = format!("[http]\ntrusted_proxies=['127.0.0.1/32']\nper_ip_burst=1\n{ENABLED}");
    let service = Service::start(app, settings(&config)).await.expect("服務");
    for (value, expected) in [
        ("192.0.2.1", 200),
        ("192.0.2.2", 200),
        ("192.0.2.1", 429),
        ("invalid", 200),
        ("invalid", 429),
    ] {
        let mut req = echo();
        req.headers_mut()
            .insert("x-forwarded-for", header::HeaderValue::from_static(value));
        assert_eq!(
            service.gate.respond(req, ids(), local()).await.status(),
            expected
        );
    }
    assert_eq!(stats.proxy_fallback(), 2);
}

#[tokio::test(start_paused = true)]
async fn concurrent_requests_cannot_overdraw_a_source() {
    let service = start(ENABLED).await;
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..64 {
        let gate = Arc::clone(&service.gate);
        tasks.spawn(async move { gate.respond(echo(), ids(), local()).await.status() });
    }
    let mut accepted = 0;
    while let Some(result) = tasks.join_next().await {
        let status = result.expect("請求正常結束");
        assert!(matches!(
            status,
            StatusCode::OK | StatusCode::TOO_MANY_REQUESTS
        ));
        accepted += usize::from(status == StatusCode::OK);
    }
    assert_eq!(accepted, 32);
}

#[tokio::test(start_paused = true)]
async fn idle_source_accrues_credit_across_every_published_rate() {
    let config = |rate| format!("[http]\nper_ip_burst=1\nper_ip_rate_per_sec={rate}\n{ENABLED}");
    let mut service = start(&config(1)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), local()).await.status(),
        200
    );
    tokio::time::advance(Duration::from_millis(250)).await;
    assert!(
        service
            .reload(settings(&config(4)))
            .await
            .expect("提高速率")
    );
    tokio::time::advance(Duration::from_millis(125)).await;
    assert!(
        service
            .reload(settings(&config(2)))
            .await
            .expect("降低速率")
    );
    tokio::time::advance(Duration::from_millis(124)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), local()).await.status(),
        429
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), local()).await.status(),
        200
    );
}

#[tokio::test(start_paused = true)]
async fn source_reload_preserves_debt_and_separates_native_ipv6_addresses() {
    let mut service = start(&format!("[http]\nper_ip_burst=1\n{ENABLED}")).await;
    let first = "2001:db8::1".parse().expect("第一個來源");
    let second = "2001:db8::2".parse().expect("第二個來源");
    assert_eq!(
        service.gate.respond(echo(), ids(), first).await.status(),
        200
    );
    let next = settings(&format!(
        "[http]\nper_ip_burst=2\nper_ip_rate_per_sec=2\n{ENABLED}"
    ));
    assert!(service.reload(next).await.expect("熱重載"));
    tokio::time::advance(Duration::from_millis(499)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), first).await.status(),
        429
    );
    assert_eq!(
        service.gate.respond(echo(), ids(), second).await.status(),
        200
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(
        service.gate.respond(echo(), ids(), first).await.status(),
        200
    );
    assert_eq!(
        service.gate.respond(echo(), ids(), first).await.status(),
        429
    );
}

#[tokio::test(start_paused = true)]
async fn invalid_queries_consume_source_quota_but_disallowed_hosts_do_not() {
    let service = start(&format!("[http]\nper_ip_burst=1\n{ENABLED}")).await;
    let gate = &service.gate;
    let mut bad_host = echo();
    bad_host.headers_mut().insert(
        header::HOST,
        header::HeaderValue::from_static("unapproved.invalid"),
    );
    assert_eq!(gate.respond(bad_host, ids(), local()).await.status(), 400);
    let mut bad_query = echo();
    *bad_query.uri_mut() = "/api/v1/echo?bad=%GG".parse().expect("可傳送的 URI");
    assert_eq!(gate.respond(bad_query, ids(), local()).await.status(), 400);
    assert_eq!(gate.respond(echo(), ids(), local()).await.status(), 429);
}
