use axum::http::{HeaderValue, header};

use super::*;
use crate::context::{Reply, RequestContext};
use crate::endpoint::{Endpoint, HttpMethod};
use crate::fixtures::{ENABLED, application, descriptor, ids, local, settings};
use crate::routes::Application;
use crate::service::{Service, check};

mod route_authorization;

struct StaticBearer;

proptest::proptest! {
    #[test]
    fn authorization_cannot_be_crowded_out_or_formatted(before in 0usize..40) {
        let mut map = HeaderMap::new();
        for n in 0..=40 {
            if n == before {
                map.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer example-value"));
            }
            let key = header::HeaderName::from_bytes(format!("x-key-{n}").as_bytes()).expect("合法自訂標頭");
            map.insert(key, HeaderValue::from_static("example-header"));
        }
        let parsed = AuthHeaders::from_header_map(&map);
        assert_eq!(parsed.headers.len(), MAX_AUTH_HEADERS);
        assert_eq!(parsed.bearer_token(), Some("example-value"));
        assert_eq!(parsed, parsed.clone());
        let debug = format!("{parsed:#?}");
        assert!(!debug.contains("example") && !debug.contains("x-key"));
        map.append(header::AUTHORIZATION, HeaderValue::from_static("Bearer duplicate"));
        let duplicate = AuthHeaders::from_header_map(&map);
        assert!(duplicate.authorization().is_none());
        assert_ne!(parsed, duplicate);
    }
}

impl Authenticator for StaticBearer {
    fn authenticate<'a>(
        &'a self,
        headers: &'a AuthHeaders,
        _client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        let auth = headers.authorization().map(str::to_owned);
        Box::pin(async move {
            match auth.as_deref() {
                Some("Bearer reader") => Principal::new("user-1", ["orders.read".into()]),
                Some("Bearer admin") => {
                    Principal::new("admin-1", ["orders.read".into(), "orders.write".into()])
                }
                _ => Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    error_code!("auth.invalid_token"),
                )),
            }
        })
    }
}

#[test]
fn principal_and_scope_validation_enforces_safe_bounds() {
    assert!(Principal::new("", []).is_err());
    assert!(Principal::new("bad subject", []).is_err());
    assert!(Principal::new("a".repeat(129), []).is_err());
    assert!(Principal::new("ok", ["BadScope".into()]).is_err());
    assert!(Principal::new("ok", [".bad".into()]).is_err());
    assert!(!valid_scope(""));
    assert!(valid_scope("orders:read_v1"));

    let many_scopes: Vec<_> = (0..65).map(|i| format!("s.{i}")).collect();
    assert!(Principal::new("ok", many_scopes).is_err());

    let mut raw = HeaderMap::new();
    raw.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer abc"),
    );
    raw.insert("x-api-key", HeaderValue::from_static("key-1"));
    raw.insert("cookie", HeaderValue::from_static("secret=1"));
    let parsed = AuthHeaders::from_header_map(&raw);
    assert_eq!(parsed.authorization(), Some("Bearer abc"));
    assert_eq!(parsed.bearer_token(), Some("abc"));
    assert_eq!(parsed.header("X-Api-Key"), Some("key-1"));
    assert_eq!(parsed.header("cookie"), None);

    for bad_auth in ["Basic abc", "Bearer ", "Bearer a b"] {
        let mut bad = HeaderMap::new();
        bad.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(bad_auth).expect("測試標頭"),
        );
        assert_eq!(AuthHeaders::from_header_map(&bad).bearer_token(), None);
    }

    raw.append(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer second"),
    );
    assert_eq!(AuthHeaders::from_header_map(&raw).authorization(), None);
}

#[tokio::test]
async fn authenticator_fn_and_reply_headers_work_end_to_end() -> Result<(), crate::ServerError> {
    let auth = crate::authenticator_fn(|headers: AuthHeaders, _client: ClientInfo| async move {
        match headers.bearer_token() {
            Some("tok") => Principal::new("usr_fn", ["items.create".into()]),
            _ => Err(ApiError::unauthorized()),
        }
    });
    let create_op = Endpoint::json(
        HttpMethod::Post,
        "demo.create_item",
        "/api/v1/items",
        |ctx: RequestContext, name: String| async move {
            let page = ctx.query_parse::<u16>("page")?.unwrap_or(1);
            let sub = ctx
                .principal()
                .ok_or_else(ApiError::forbidden)?
                .subject()
                .to_owned();
            Reply::created(format!("{sub}:{name}:{page}"))
                .with_header(crate::ResponseHeader::Location, "/api/v1/items/1")
        },
    )?
    .require_scope("items.create")?;
    let app = Application::default()
        .authenticator(auth)?
        .register(descriptor(), [create_op])?;
    let service = Service::start(app, settings(ENABLED)).await?;
    let request = axum::http::Request::post("/api/v1/items?page=7")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer tok")
        .body(axum::body::Body::from("\"box\""))
        .expect("合法建立請求");
    let response = service.gate.respond(request, ids(), local()).await;
    assert_eq!(response.status(), 201);
    assert_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/api/v1/items/1")
    );
    assert_eq!(
        response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        crate::fixtures::json(response).await,
        serde_json::json!("usr_fn:box:7")
    );
    Ok(())
}

#[test]
fn protected_endpoints_fail_closed_when_authenticator_is_missing() -> Result<(), crate::ServerError>
{
    let read_op = Endpoint::query(
        HttpMethod::Get,
        "demo.orders",
        "/api/v1/orders",
        |ctx: RequestContext| async move {
            let subject = ctx
                .principal()
                .map_or("anon", Principal::subject)
                .to_owned();
            Ok(Reply::ok(subject))
        },
    )?
    .require_scope("orders.read")?;
    let app = Application::default().register(descriptor(), [read_op])?;
    assert!(check(&app, &settings(ENABLED)).is_err());
    assert!(check(&app, &settings("")).is_err());
    assert!(
        Endpoint::json(
            HttpMethod::Post,
            "demo.a",
            "/api/v1/a",
            |_, v: u8| async move { Ok(Reply::ok(v)) }
        )?
        .require_scope("Bad")
        .is_err()
    );
    assert!(
        application()
            .authenticator(StaticBearer)?
            .authenticator(StaticBearer)
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn authenticator_enforces_401_403_and_injects_principal() -> Result<(), crate::ServerError> {
    let read_op = Endpoint::query(
        HttpMethod::Get,
        "demo.orders",
        "/api/v1/orders",
        |ctx: RequestContext| async move {
            let subject = ctx
                .principal()
                .map_or("anon", Principal::subject)
                .to_owned();
            Ok(Reply::ok(subject))
        },
    )?
    .require_scope("orders.read")?;
    let write_op = Endpoint::json(
        HttpMethod::Post,
        "demo.write_orders",
        "/api/v1/orders",
        |ctx: RequestContext, value: String| async move {
            let sub = ctx
                .principal()
                .map_or("anon", Principal::subject)
                .to_owned();
            Ok(Reply::created(format!("{sub}:{value}")))
        },
    )?
    .require_scope("orders.write")?;
    let app = Application::default()
        .authenticator(StaticBearer)?
        .register(descriptor(), [read_op, write_op])?;
    let service = Service::start(app, settings(ENABLED)).await?;

    let unauth = axum::http::Request::get("/api/v1/orders")
        .header(header::HOST, "localhost")
        .body(axum::body::Body::empty())
        .expect("未認證請求");
    assert_eq!(
        service.gate.respond(unauth, ids(), local()).await.status(),
        401
    );

    let forbidden = axum::http::Request::post("/api/v1/orders")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer reader")
        .body(axum::body::Body::from("\"x\""))
        .expect("權限不足請求");
    assert_eq!(
        service
            .gate
            .respond(forbidden, ids(), local())
            .await
            .status(),
        403
    );

    let ok_read = axum::http::Request::get("/api/v1/orders")
        .header(header::HOST, "localhost")
        .header(header::AUTHORIZATION, "Bearer reader")
        .body(axum::body::Body::empty())
        .expect("合法讀取請求");
    let resp = service.gate.respond(ok_read, ids(), local()).await;
    assert_eq!(resp.status(), 200);
    assert_eq!(
        crate::fixtures::json(resp).await,
        serde_json::json!("user-1")
    );

    let ok_write = axum::http::Request::post("/api/v1/orders")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer admin")
        .body(axum::body::Body::from("\"new\""))
        .expect("合法寫入請求");
    let resp = service.gate.respond(ok_write, ids(), local()).await;
    assert_eq!(resp.status(), 201);
    assert_eq!(
        crate::fixtures::json(resp).await,
        serde_json::json!("admin-1:new")
    );
    Ok(())
}
