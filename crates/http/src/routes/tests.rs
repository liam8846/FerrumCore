use axum::body::Body;
use axum::http::{Request, header};
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #[test]
    fn path_templates_reject_invalid_segments_and_duplicate_params(
        candidate in proptest::collection::vec(prop_oneof![Just('a'),Just('_'),Just('/'),Just('-'),any::<char>()],0..150)
    ){
        let value=candidate.iter().collect::<String>();
        let path=format!("/api/v1/{value}");
        let valid=(1..=120).contains(&value.len()) && !value.starts_with('/') && !value.ends_with('/')
            && !value.contains("//") && value.split('/').count() <= 16 && value.split('/').all(|p| !p.is_empty() && p.bytes().all(|b|matches!(b,b'a'..=b'z'|b'0'..=b'9'|b'-'|b'_')));
        if !value.contains(['{', '}']) {
            prop_assert_eq!(valid_path(&path), valid);
        }
    }
}

use super::*;
use crate::ApiError;
use crate::fixtures::{ENABLED, PATH, descriptor, ids, json, local, post, start};
use crate::service::Service;

#[tokio::test]
async fn response_floor_rejects_start_and_reload_without_replacing_live_routes()
-> Result<(), ServerError> {
    let app = || {
        Application::default().register(
            descriptor(),
            [route("demo.echo", PATH)?.with_min_response_bytes(4333)?],
        )
    };
    let settings = |limit| {
        crate::fixtures::settings(&format!("[http]\nmax_response_bytes={limit}\n{ENABLED}"))
    };
    assert!(Service::start(app()?, settings(4332)).await.is_err());
    let mut service = Service::start(app()?, settings(4333)).await?;
    assert!(service.reload(settings(1024)).await.is_err());
    assert_eq!(
        service
            .gate
            .respond(post("1"), ids(), local())
            .await
            .status(),
        200
    );
    Ok(())
}

fn route(name: &'static str, path: &'static str) -> Result<Endpoint, ServerError> {
    Ok(Endpoint::post(
        name,
        path,
        |_, n: u16| async move { Ok(crate::Reply::ok(n)) },
    )?
    .public())
}

#[test]
fn route_assembly_errors_report_precise_safe_diagnostics() {
    let bad_path = route("demo.bad", "/bad").err().expect("無效路徑");
    let diag = bad_path.route_diagnostic().expect("路由診斷");
    assert_eq!(diag.issue(), crate::RouteIssue::InvalidPath);
    assert_eq!(diag.endpoint(), Some("demo.bad"));
    assert_eq!(diag.path(), Some("/bad"));

    let wrong_prefix = Application::default()
        .register(descriptor(), [route("other.echo", PATH).expect("有效路由")])
        .err()
        .expect("前綴不符");
    assert_eq!(
        wrong_prefix.route_diagnostic().map(|d| d.issue()),
        Some(crate::RouteIssue::ModulePrefixMismatch)
    );

    let dup_id = Application::default()
        .register(
            descriptor(),
            [
                route("demo.echo", PATH).expect("路由一"),
                route("demo.echo", "/api/v1/other").expect("路由二"),
            ],
        )
        .err()
        .expect("重複識別");
    assert_eq!(
        dup_id.route_diagnostic().map(|d| d.issue()),
        Some(crate::RouteIssue::DuplicateEndpointId)
    );

    let dup_path = Application::default()
        .register(
            descriptor(),
            [
                route("demo.one", PATH).expect("路由一"),
                route("demo.two", PATH).expect("路由二"),
            ],
        )
        .err()
        .expect("重複路徑");
    assert_eq!(
        dup_path.route_diagnostic().map(|d| d.issue()),
        Some(crate::RouteIssue::DuplicateRoutePath)
    );

    let secret = Endpoint::post("demo.secret", PATH, |_, n: u16| async move {
        Ok(crate::Reply::ok(n))
    })
    .expect("有效路由")
    .require_auth();
    let missing_auth = Application::default()
        .register(descriptor(), [secret])
        .expect("登錄成功");
    let err = crate::service::check(&missing_auth, &crate::fixtures::settings(ENABLED))
        .expect_err("缺少驗證器");
    let diag = err.route_diagnostic().expect("路由診斷");
    assert_eq!(diag.issue(), crate::RouteIssue::MissingAuthenticator);
    assert_eq!(diag.endpoint(), Some("demo.secret"));
}

#[tokio::test]
async fn oversized_output_returns_no_partial_content() {
    let exact = "x".repeat(BODY_LIMIT - 2);
    assert_eq!(json(encode(&exact)).await, json!(exact));
    let response = encode("x".repeat(BODY_LIMIT - 1));
    assert_eq!(response.status(), 500);
    let body = axum::body::to_bytes(response.into_body(), 0)
        .await
        .expect("空白回應");
    assert!(body.is_empty());
}

#[test]
fn distinct_routes_survive_registration_and_share_the_same_owner() -> Result<(), ServerError> {
    let app = Application::default()
        .problem_namespace("urn:demo:problem:")?
        .register(
            descriptor(),
            [
                route("demo.echo", PATH)?,
                route("demo.next", "/api/v1/next")?,
            ],
        )?;
    assert_eq!(app.module_count(), 1);
    assert_eq!(app.namespace, "urn:demo:problem:");
    assert_eq!(app.paths.len(), 2);
    assert!(app.paths.contains(&(HttpMethod::Post, PATH)));
    assert!(app.paths.contains(&(HttpMethod::Post, "/api/v1/next")));
    Ok(())
}

#[test]
fn invalid_routes_are_rejected_before_router_construction() {
    for path in [
        "",
        "/api/v1/",
        "/api/v0/name",
        "/api/v01/name",
        "/api/v100/name",
        "/health/ready",
        "/api/v1/{}",
        "/api/v1/{1bad}",
        "/api/v1/{id}/{id}",
        "/api/v1/a{id}",
        "/api/v1/:id",
        "/api/v1/a//b",
        "/api/v1/x%2f",
        "/api/v1/../x",
        "/api/v1/Name",
        "/api/v1/?a",
    ] {
        assert!(route("demo.valid", path).is_err(), "{path}");
    }
    assert!(route("demo.!", PATH).is_err());
    for (name, path) in [
        ("demo.echo", "/api/v1/alt"),
        ("demo.other", PATH),
        ("other.echo", "/api/v1/alt"),
    ] {
        let first = route("demo.echo", PATH).expect("有效");
        let second = route(name, path).expect("有效");
        assert!(
            Application::default()
                .register(descriptor(), [first, second])
                .is_err()
        );
    }
    for prefix in ["urn:", "bad:prefix:", "urn:a::", "urn:안:", "urn:a"] {
        assert!(Application::default().problem_namespace(prefix).is_err());
    }
}

#[tokio::test]
async fn wrong_method_preserves_the_list_of_accepted_methods() {
    let service = start(ENABLED).await;
    let request = Request::get(PATH)
        .header("host", "localhost")
        .body(Body::empty())
        .expect("請求");
    let response = service.gate.respond(request, ids(), local()).await;
    assert_eq!(response.status(), 405);
    assert_eq!(response.headers().get(header::ALLOW).expect("方法"), "POST");
    assert_eq!(
        json(response).await.get("code"),
        Some(&json!("http.method_not_allowed"))
    );
}

#[tokio::test]
async fn missing_media_type_and_invalid_json_do_not_reach_the_operation() {
    let service = start(ENABLED).await;
    let missing = Request::post(PATH)
        .header("host", "localhost")
        .body(Body::empty())
        .expect("請求");
    assert_eq!(
        service.gate.respond(missing, ids(), local()).await.status(),
        415
    );
    for (input, status) in [
        ("{", 400),
        (r#"{"value":1,"secret":"private"}"#, 422),
        (r#"{"value":1,"value":2}"#, 422),
        (r#"{"value":"private"}"#, 422),
        (r#"{"value":256}"#, 422),
        (r#"{"value":0}"#, 422),
    ] {
        let response = service.gate.respond(post(input), ids(), local()).await;
        assert_eq!(response.status(), status, "{input}");
        if status == 422 {
            assert!(!response.headers().contains_key("connection"));
        }
        let body = json(response).await;
        assert!(!body.to_string().contains("private"));
        if status == 422 {
            assert!(body.pointer("/errors/0/code").is_some());
        }
    }
    let response = service
        .gate
        .respond(post(r#"{"value":2}"#), ids(), local())
        .await;
    assert_eq!(json(response).await, json!(2));
}

#[tokio::test]
async fn multi_method_and_parameterized_async_routes_dispatch_cleanly() -> Result<(), ServerError> {
    let get_item = Endpoint::get("demo.get_item", "/api/v1/items/{id}", |ctx| async move {
        let id = ctx.param("id").ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ferrum_error::error_code!("demo.missing"),
            )
        })?;
        if id == "missing" {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ferrum_error::error_code!("demo.not_found"),
            ));
        }
        Ok(crate::Reply::ok(id.to_owned()))
    })?
    .public();
    let put_item = Endpoint::put(
        "demo.put_item",
        "/api/v1/items/{id}",
        |_, val: u8| async move { Ok(crate::Reply::ok(val)) },
    )?
    .public();
    let app = Application::default().register(descriptor(), [get_item, put_item])?;
    let service = Service::start(app, crate::fixtures::settings(ENABLED)).await?;
    let ok_get = Request::get("/api/v1/items/42")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .expect("查詢請求");
    assert_eq!(
        json(service.gate.respond(ok_get, ids(), local()).await).await,
        json!("42")
    );
    let miss_get = Request::get("/api/v1/items/missing")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .expect("查詢不存在");
    let miss_reply = service.gate.respond(miss_get, ids(), local()).await;
    assert_eq!(miss_reply.status(), 404);
    assert_eq!(
        json(miss_reply).await.get("code"),
        Some(&json!("demo.not_found"))
    );
    let put_req = Request::put("/api/v1/items/42")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("7"))
        .expect("更新請求");
    assert_eq!(
        json(service.gate.respond(put_req, ids(), local()).await).await,
        json!(7)
    );
    Ok(())
}

#[tokio::test]
async fn context_endpoints_support_path_body_query_and_custom_status_and_limits()
-> Result<(), ServerError> {
    use crate::context::{Reply, RequestContext, SuccessStatus};
    let put_item = Endpoint::put(
        "demo.upsert",
        "/api/v2/items/{id}",
        |ctx: RequestContext, body: String| async move {
            let item = ctx.param("id").unwrap_or_default().to_owned();
            let mode = ctx.query("mode").unwrap_or("default").to_owned();
            let req_id = ctx.request_id();
            assert_eq!(ctx.trace_id().len(), 32);
            assert!(!req_id.is_empty());
            Ok(Reply::created(format!("{item}:{mode}:{body}")))
        },
    )?
    .public()
    .with_success_status(SuccessStatus::Created)
    .with_max_request_bytes(32 * 1024)?
    .with_max_response_bytes(32 * 1024)?;

    let delete_item = Endpoint::delete(
        "demo.remove",
        "/api/v2/items/{id}",
        |_ctx: RequestContext| async move { Ok(Reply::no_content()) },
    )?
    .public()
    .with_success_status(SuccessStatus::NoContent);

    let app = Application::default().register(descriptor(), [put_item, delete_item])?;
    let service = Service::start(app, crate::fixtures::settings(ENABLED)).await?;
    let large = "a".repeat(20_000);
    let put_req = Request::put("/api/v2/items/abc?mode=fast")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(format!("\"{large}\"")))
        .expect("建立請求");
    let put_resp = service.gate.respond(put_req, ids(), local()).await;
    assert_eq!(put_resp.status(), 201);
    let body = axum::body::to_bytes(put_resp.into_body(), 32 * 1024)
        .await
        .expect("回應");
    let decoded: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(decoded, json!(format!("abc:fast:{large}")));

    let del_req = Request::delete("/api/v2/items/abc")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .expect("刪除請求");
    let del_resp = service.gate.respond(del_req, ids(), local()).await;
    assert_eq!(del_resp.status(), 204);
    let empty = axum::body::to_bytes(del_resp.into_body(), 1024)
        .await
        .expect("無內容");
    assert!(empty.is_empty());
    Ok(())
}

#[tokio::test]
async fn empty_post_endpoints_enforce_body_limits_and_path_params() -> Result<(), ServerError> {
    use crate::context::{Reply, RequestContext, SuccessStatus};
    let trigger = Endpoint::post_empty(
        "demo.trigger",
        "/api/v1/items/{id}/run",
        |ctx: RequestContext| async move {
            let id = ctx.param("id").unwrap_or_default().to_owned();
            Ok(Reply::ok(format!("ran:{id}")))
        },
    )?
    .public()
    .with_max_request_bytes(1024)?;
    let reset = Endpoint::post_empty("demo.reset", "/api/v1/reset", |_| async {
        Ok(Reply::no_content())
    })?
    .public()
    .with_success_status(SuccessStatus::NoContent);
    let app = Application::default().register(descriptor(), [trigger, reset])?;
    let service = Service::start(app, crate::fixtures::settings(ENABLED)).await?;
    let ok_trigger = Request::post("/api/v1/items/abc/run")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .expect("無本文 POST");
    assert_eq!(
        json(service.gate.respond(ok_trigger, ids(), local()).await).await,
        json!("ran:abc")
    );
    let ok_reset = Request::post("/api/v1/reset")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .expect("無回應 POST");
    assert_eq!(
        service
            .gate
            .respond(ok_reset, ids(), local())
            .await
            .status(),
        204
    );
    for (body, expected) in [("x".to_owned(), 400), ("x".repeat(2048), 413)] {
        let req = Request::post("/api/v1/items/abc/run")
            .header(header::HOST, "localhost")
            .body(Body::from(body))
            .expect("非空本文 POST");
        assert_eq!(
            service.gate.respond(req, ids(), local()).await.status(),
            expected
        );
    }
    Ok(())
}

#[tokio::test]
async fn patch_endpoint_dispatches_json_body() -> Result<(), ServerError> {
    use crate::context::{Reply, RequestContext};
    let patch_item = Endpoint::patch(
        "demo.patch",
        "/api/v1/items/{id}",
        |ctx: RequestContext, body: u8| async move {
            let id = ctx.param("id").unwrap_or_default().to_owned();
            Ok(Reply::ok(format!("{id}:{body}")))
        },
    )?
    .public();
    let app = Application::default().register(descriptor(), [patch_item])?;
    let service = Service::start(app, crate::fixtures::settings(ENABLED)).await?;
    let patch_req = Request::patch("/api/v1/items/z9")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("9"))
        .expect("PATCH 請求");
    assert_eq!(
        json(service.gate.respond(patch_req, ids(), local()).await).await,
        json!("z9:9")
    );
    Ok(())
}
