use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, header};

use super::StaticBearer;
use crate::auth::Principal;
use crate::context::{Reply, RequestContext};
use crate::endpoint::{Endpoint, HttpMethod};
use crate::fixtures::{ENABLED, descriptor, ids, json, local, settings};
use crate::service::Service;
use crate::{ApiError, Application};

const PUBLIC_ITEM: &str = "/api/v1/items/{id}";
const PRIVATE_ITEM: &str = "/api/v1/items/current";

fn item_request(method: Method, path: &str, token: Option<&str>) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, token);
    }
    request.body(Body::empty()).expect("建立測試請求")
}

#[tokio::test]
async fn overlapping_routes_use_the_selected_handlers_authorization()
-> Result<(), crate::ServerError> {
    for reverse in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let invoked = Arc::clone(&calls);
        let protected = Endpoint::query(
            HttpMethod::Get,
            "demo.private_item",
            PRIVATE_ITEM,
            move |ctx: RequestContext| {
                invoked.fetch_add(1, Ordering::Relaxed);
                async move {
                    let user = ctx
                        .principal()
                        .map(Principal::subject)
                        .ok_or_else(ApiError::unauthorized)?;
                    Ok(Reply::ok(user.to_owned()))
                }
            },
        )?
        .require_scope("orders.write")?;
        let public = Endpoint::query(
            HttpMethod::Get,
            "demo.public_item",
            PUBLIC_ITEM,
            |_| async { Ok(Reply::ok("public")) },
        )?;
        let endpoints = if reverse {
            [protected, public]
        } else {
            [public, protected]
        };
        let app = Application::default()
            .authenticator(StaticBearer)?
            .register(descriptor(), endpoints)?;
        let service = Service::start(app, settings(ENABLED)).await?;

        for (method, token, status) in [
            (Method::GET, None, 401),
            (Method::HEAD, None, 401),
            (Method::GET, Some("Bearer reader"), 403),
        ] {
            let request = item_request(method, PRIVATE_ITEM, token);
            let response = service.gate.respond(request, ids(), local()).await;
            assert_eq!(response.status(), status);
            assert_eq!(
                response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .expect("Problem JSON"),
                "application/problem+json"
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let public = item_request(Method::GET, "/api/v1/items/other", None);
        assert_eq!(
            json(service.gate.respond(public, ids(), local()).await).await,
            "public"
        );
        let authorized = item_request(Method::GET, PRIVATE_ITEM, Some("Bearer admin"));
        assert_eq!(
            json(service.gate.respond(authorized, ids(), local()).await).await,
            "admin-1"
        );
        let head = item_request(Method::HEAD, PRIVATE_ITEM, Some("Bearer admin"));
        let response = service.gate.respond(head, ids(), local()).await;
        assert_eq!(response.status(), 200);
        assert!(
            axum::body::to_bytes(response.into_body(), 0)
                .await
                .expect("HEAD 回應本文")
                .is_empty()
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
    Ok(())
}

#[tokio::test]
async fn method_fallback_and_cors_use_the_selected_paths_methods() -> Result<(), crate::ServerError>
{
    let public = Endpoint::json(
        HttpMethod::Post,
        "demo.update",
        PUBLIC_ITEM,
        |_, value: u8| async move { Ok(Reply::ok(value)) },
    )?;
    let protected = Endpoint::query(HttpMethod::Get, "demo.read", PRIVATE_ITEM, |_| async {
        Ok(Reply::ok(1_u8))
    })?
    .require_auth();
    let app = Application::default()
        .authenticator(StaticBearer)?
        .register(descriptor(), [public, protected])?;
    let config =
        "[http]\nallowed_origins=['https://app.example.com']\n[modules.demo]\nenabled=true";
    let service = Service::start(app, settings(config)).await?;

    let post = item_request(Method::POST, PRIVATE_ITEM, None);
    let response = service.gate.respond(post, ids(), local()).await;
    assert_eq!(response.status(), 405);
    assert_eq!(
        response.headers().get(header::ALLOW).expect("允許方法"),
        "GET,HEAD"
    );
    for (path, methods) in [(PRIVATE_ITEM, "GET"), ("/api/v1/items/other", "POST")] {
        let mut request = item_request(Method::OPTIONS, path, None);
        request.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("https://app.example.com"),
        );
        request.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_METHOD,
            HeaderValue::from_static(methods),
        );
        let response = service.gate.respond(request, ids(), local()).await;
        assert_eq!(response.status(), 204);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_METHODS)
                .expect("預檢方法"),
            methods
        );
    }
    Ok(())
}

#[tokio::test]
async fn reloaded_routes_bind_body_limits_and_module_config_to_the_selected_handler()
-> Result<(), crate::ServerError> {
    #[derive(serde::Deserialize)]
    struct Config {
        label: String,
    }

    let public = Endpoint::json(
        HttpMethod::Post,
        "demo.update",
        PUBLIC_ITEM,
        |_, value: String| async move { Ok(Reply::ok(value.len())) },
    )?
    .with_max_request_bytes(1024)?;
    let protected = Endpoint::json(
        HttpMethod::Post,
        "locked.update",
        PRIVATE_ITEM,
        |ctx: RequestContext, value: String| async move {
            let config = ctx
                .module_config::<Config>()?
                .ok_or_else(ApiError::bad_request)?;
            Ok(Reply::ok(format!("{}:{}", config.label, value.len())))
        },
    )?
    .require_scope("orders.write")?
    .with_max_request_bytes(4096)?;
    let locked = ferrum_kernel::ModuleDescriptor::new(
        "locked".parse()?,
        "受保護",
        ferrum_kernel::Version::new(1, 0, 0),
        "測試",
    )?;
    let app = Application::default()
        .authenticator(StaticBearer)?
        .register(descriptor(), [public])?
        .register(locked, [protected])?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let payload = serde_json::json!("x".repeat(1500)).to_string();
    let request = || {
        Request::post(PRIVATE_ITEM)
            .header(header::HOST, "localhost")
            .header(header::AUTHORIZATION, "Bearer admin")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, payload.len())
            .body(Body::from(payload.clone()))
            .expect("建立測試請求")
    };

    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        413
    );
    assert!(
        service
            .reload(settings(
                "[modules.demo]\nenabled=true\n[modules.locked]\nenabled=true\nlabel='Private'"
            ))
            .await?
    );
    assert_eq!(
        json(service.gate.respond(request(), ids(), local()).await).await,
        "Private:1500"
    );
    assert!(service.reload(settings(ENABLED)).await?);
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        413
    );
    Ok(())
}
