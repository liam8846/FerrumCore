use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, header};
use axum::response::Response;
use proptest::prelude::*;

use super::*;
mod mutation;
use crate::fixtures::{ENABLED, descriptor, ids, json, local, settings};
use crate::service::Service;
use crate::{
    Application, AuthHeaders, Endpoint, HttpMethod, Reply, RequestContext, ServerError,
    authenticator_fn,
};

const CONFIG: &str = "[http]\ncookies_enabled=true\ntrusted_proxies=['127.0.0.1/32']\nallowed_origins=['https://ui.example.com']\n[modules.demo]\nenabled=true";
const LOGIN: &str = "/api/v1/login";
const SESSION: &str = "/api/v1/session";
const REFRESH: &str = "/api/v1/refresh";
const HEADER: &str = "/api/v1/header";
const CSRF: &str = "https://localhost";
const UI: &str = "https://ui.example.com";

const CREDENTIAL_CASES: [(Method, &str, &str, &str, u16); 8] = [
    (
        Method::GET,
        SESSION,
        "__Host-session=session-test; __Host-refresh=private",
        "bad",
        200,
    ),
    (
        Method::HEAD,
        SESSION,
        "__Host-session=session-test",
        "bad",
        200,
    ),
    (
        Method::GET,
        SESSION,
        "__Host-session=bad",
        "header-test",
        401,
    ),
    (
        Method::GET,
        SESSION,
        "__Host-session=refresh-test",
        "header-test",
        403,
    ),
    (
        Method::GET,
        SESSION,
        "__Host-session=stale",
        "header-test",
        500,
    ),
    (
        Method::GET,
        HEADER,
        "__Host-session=session-test",
        "bad",
        401,
    ),
    (
        Method::GET,
        HEADER,
        "__Host-session=stale",
        "header-test",
        200,
    ),
    (
        Method::POST,
        REFRESH,
        "__Host-refresh=refresh-test",
        "bad",
        200,
    ),
];

fn session() -> CookieName {
    CookieName::new("__Host-session").expect("合法名稱")
}

fn refresh() -> CookieName {
    CookieName::new("__Host-refresh").expect("合法名稱")
}

fn endpoints() -> Result<[Endpoint; 5], ServerError> {
    let login = Endpoint::public_json_with_context(
        HttpMethod::Post,
        "demo.login",
        LOGIN,
        |_, valid: bool| async move {
            if !valid {
                return Err(ApiError::unauthorized()
                    .clear_cookie(session())?
                    .clear_cookie(refresh())?);
            }
            let value = CookieValue::new("demo=value")?;
            Reply::no_content()
                .with_cookie(session(), value.clone(), Duration::from_secs(60))?
                .with_cookie(refresh(), value, Duration::from_secs(90))
        },
    )?
    .with_cookie_policy(CookiePolicy::default().write(session()).write(refresh()))?;
    let account = Endpoint::public_query(
        HttpMethod::Get,
        "demo.account",
        SESSION,
        |ctx: RequestContext| async move {
            assert!(ctx.cookie(&session()).is_some());
            assert!(ctx.cookie(&refresh()).is_none());
            Ok(Reply::ok("account"))
        },
    )?
    .require_scope("account.read")?
    .with_cookie_policy(
        CookiePolicy::default()
            .authenticate_with(session())
            .read(session()),
    )?;
    let renew = Endpoint::public_json_with_context(
        HttpMethod::Post,
        "demo.refresh",
        REFRESH,
        |_, _: bool| async { Ok(Reply::ok("short-lived-test-token")) },
    )?
    .require_auth()
    .with_cookie_policy(
        CookiePolicy::default()
            .authenticate_with(refresh())
            .write(refresh()),
    )?;
    let header =
        Endpoint::public_get("demo.header", HEADER, |_| async { Ok("bearer") })?.require_auth();
    let read_only = Endpoint::public_json_with_context(
        HttpMethod::Post,
        "demo.read_only",
        "/api/v1/read_only",
        |_, _: bool| async {
            Err::<Reply<()>, _>(ApiError::unauthorized().clear_cookie(session())?)
        },
    )?
    .with_cookie_policy(CookiePolicy::default().read(session()))?;
    Ok([login, account, renew, header, read_only])
}

fn app() -> Result<Application, ServerError> {
    Application::default()
        .authenticator(authenticator_fn(|headers: AuthHeaders, _| async move {
            if headers.bearer_token() == Some("header-test") {
                Principal::new("header", [])
            } else {
                Err(ApiError::unauthorized())
            }
        }))?
        .cookie_authenticator(|value: CookieValue, _: ClientInfo| async move {
            match value.expose_secret() {
                "session-test" => Principal::new("session", ["account.read".to_owned()]),
                "refresh-test" => Principal::new("refresh", []),
                "stale" => Err(ApiError::unauthorized().clear_cookie(refresh())?),
                _ => Err(ApiError::unauthorized()),
            }
        })?
        .register(descriptor(), endpoints()?)
}

fn request(method: Method, path: &str, origin: Option<&str>, body: &'static str) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header("x-forwarded-proto", "https")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(origin) = origin {
        builder = builder
            .header(header::ORIGIN, origin)
            .header(CSRF_HEADER, "1");
    }
    builder.body(Body::from(body)).expect("測試請求")
}

async fn respond(service: &Service, request: Request<Body>) -> Response {
    service.gate.respond(request, ids(), local()).await
}

fn assert_no_store(response: &Response) {
    let values: Vec<_> = response
        .headers()
        .get_all(header::CACHE_CONTROL)
        .iter()
        .collect();
    assert_eq!(values, [&HeaderValue::from_static("no-store")]);
}

#[tokio::test]
async fn login_issues_and_application_error_clears_separate_cookies() -> Result<(), ServerError> {
    let service = Service::start(app()?, settings(CONFIG)).await?;
    let request_ok = request(Method::POST, LOGIN, Some(CSRF), "true");
    let response = respond(&service, request_ok).await;
    assert_eq!(response.status(), 204);
    assert_no_store(&response);
    let cookies: Vec<_> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .collect();
    assert_eq!(cookies.len(), 2);
    for value in cookies {
        assert!(value.is_sensitive());
        let line = value.to_str().expect("有效標頭");
        assert!(line.starts_with("__Host-"));
        assert!(line.contains("=demo=value; Max-Age="));
        assert!(line.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"));
        assert!(!line.contains("Domain="));
    }
    let response = respond(&service, request(Method::POST, LOGIN, Some(CSRF), "false")).await;
    assert_eq!(response.status(), 401);
    assert_no_store(&response);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .expect("Problem JSON"),
        "application/problem+json"
    );
    let cookies: Vec<_> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .collect();
    assert_eq!(cookies.len(), 2);
    assert!(cookies.iter().all(|value| {
        value
            .to_str()
            .is_ok_and(|line| line.contains("=; Max-Age=0; Expires="))
    }));
    assert_eq!(
        json(response)
            .await
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("http.unauthorized")
    );
    Ok(())
}

#[tokio::test]
async fn selects_credentials_without_fallback_and_forbids_get_cookie_mutations()
-> Result<(), ServerError> {
    let service = Service::start(app()?, settings(CONFIG)).await?;
    for (method, path, cookie, bearer, status) in CREDENTIAL_CASES {
        let origin = (method == Method::POST).then_some(CSRF);
        let mut req = request(
            method,
            path,
            origin,
            if origin.is_some() { "true" } else { "" },
        );
        req.headers_mut()
            .insert(header::COOKIE, HeaderValue::from_static(cookie));
        req.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {bearer}")).expect("合法標頭"),
        );
        let response = respond(&service, req).await;
        assert_eq!(response.status(), status);
        assert_no_store(&response);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    Ok(())
}

#[tokio::test]
async fn unsafe_refresh_can_clear_cookie_on_authentication_error() -> Result<(), ServerError> {
    let service = Service::start(app()?, settings(CONFIG)).await?;
    let mut req = request(Method::POST, REFRESH, Some(CSRF), "true");
    req.headers_mut().insert(
        header::COOKIE,
        HeaderValue::from_static("__Host-refresh=stale"),
    );
    let response = respond(&service, req).await;
    assert_eq!(response.status(), 401);
    assert!(response.headers().contains_key(header::SET_COOKIE));
    Ok(())
}

#[tokio::test]
async fn unsafe_read_only_route_cannot_clear_cookies() -> Result<(), ServerError> {
    let service = Service::start(app()?, settings(CONFIG)).await?;
    let req = request(Method::POST, "/api/v1/read_only", Some(CSRF), "true");
    let response = respond(&service, req).await;
    assert_eq!(response.status(), 500);
    assert_no_store(&response);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    Ok(())
}

#[tokio::test]
async fn rejects_duplicate_managed_names_and_bad_csrf_before_application() -> Result<(), ServerError>
{
    let service = Service::start(app()?, settings(CONFIG)).await?;
    for fields in [
        vec!["__Host-session=a; __Host-session=a"],
        vec!["__Host-session=a", "__Host-session=b"],
        vec!["__Host-refresh=a; broken"],
    ] {
        let mut req = request(Method::POST, LOGIN, None, "true");
        for field in fields {
            req.headers_mut()
                .append(header::COOKIE, HeaderValue::from_static(field));
        }
        let response = respond(&service, req).await;
        assert_eq!(response.status(), 400);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    for origin in [None, Some("null"), Some(UI)] {
        let response = respond(&service, request(Method::POST, LOGIN, origin, "true")).await;
        assert_eq!(response.status(), 403);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    for replacement in [None, Some("0"), Some("1")] {
        let mut req = request(Method::POST, LOGIN, Some(CSRF), "true");
        match replacement {
            None => {
                req.headers_mut().remove(CSRF_HEADER);
            }
            Some(value) => {
                req.headers_mut()
                    .append(CSRF_HEADER, HeaderValue::from_static(value));
            }
        }
        assert_eq!(respond(&service, req).await.status(), 403);
    }
    let untrusted = "192.0.2.2".parse().expect("測試位址");
    let response = service
        .gate
        .respond(request(Method::POST, LOGIN, None, "true"), ids(), untrusted)
        .await;
    assert_eq!(response.status(), 403);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    Ok(())
}

fn credentials_config() -> String {
    CONFIG.replace(
        "cookies_enabled=true",
        "cookies_enabled=true\nallow_credentials=true",
    )
}

#[tokio::test]
async fn verifies_preflight_and_preserves_vary_on_credentialed_problems() -> Result<(), ServerError>
{
    let mut service = Service::start(app()?, settings(&credentials_config())).await?;
    for (method, fields, status) in [
        ("POST", "Content-Type, X-CSRF-Protection", 204),
        ("POST", "Cookie", 403),
        ("PUT", "X-CSRF-Protection", 403),
    ] {
        let mut req = request(Method::OPTIONS, LOGIN, Some(UI), "");
        req.headers_mut().remove(CSRF_HEADER);
        req.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_METHOD,
            HeaderValue::from_static(method),
        );
        req.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            HeaderValue::from_static(fields),
        );
        let response = respond(&service, req).await;
        assert_eq!(response.status(), status);
        assert_eq!(
            response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS),
            status == 204
        );
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    let response = respond(&service, request(Method::POST, LOGIN, Some(UI), "false")).await;
    assert_eq!(response.status(), 401);
    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .expect("跨來源憑證"),
        "true"
    );
    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .expect("核准來源"),
        UI
    );
    let vary: Vec<_> = response
        .headers()
        .get_all(header::VARY)
        .iter()
        .map(|header| header.to_str().expect("標頭文字"))
        .collect();
    assert!(vary.contains(&"Origin") && vary.contains(&"Accept-Language"));

    assert!(matches!(
        service.reload(settings(ENABLED)).await,
        Err(ServerError::RestartRequired)
    ));
    assert_eq!(
        respond(&service, request(Method::POST, LOGIN, Some(UI), "true"))
            .await
            .status(),
        204
    );
    assert!(service.reload(settings(CONFIG)).await?);
    assert_eq!(
        respond(&service, request(Method::POST, LOGIN, Some(UI), "true"))
            .await
            .status(),
        403
    );
    Ok(())
}

#[tokio::test]
async fn refuses_missing_cookie_settings_or_authenticator() -> Result<(), ServerError> {
    assert!(matches!(
        Service::start(app()?, settings(ENABLED)).await,
        Err(ServerError::InvalidRoute)
    ));
    let app = Application::default()
        .authenticator(authenticator_fn(|_, _| async {
            Err(ApiError::unauthorized())
        }))?
        .register(descriptor(), endpoints()?)?;
    assert!(matches!(
        Service::start(app, settings(CONFIG)).await,
        Err(ServerError::InvalidRoute)
    ));
    Ok(())
}

proptest! {
    #[test]
    fn cookie_octets_match_rfc_6265_and_preserve_accepted_values(bytes in proptest::collection::vec(0_u8..=127, 1..70)) {
        let expected = bytes.iter().all(|b| b.is_ascii_graphic() && !matches!(*b, b'"' | b',' | b';' | b'\\'));
        let text = String::from_utf8(bytes).expect("ASCII");
        let value = CookieValue::new(&text);
        prop_assert_eq!(value.is_ok(), expected);
        if let Ok(value) = value {
            let name = session();
            let policy = CookiePolicy::default().write(name.clone());
            let mut changes = CookieChanges::default();
            changes.issue(name, value, Duration::from_secs(1)).expect("有效身分資料");
            let headers = changes.serialize(&policy, SameSite::Strict).expect("有效欄位");
            let actual = headers.0.first().expect("第一個欄位").to_str().expect("ASCII");
            let prefix = format!("__Host-session={text};");
            prop_assert!(actual.starts_with(&prefix));
        }
    }
}

#[test]
fn validates_cookie_names_and_batches() -> Result<(), ApiError> {
    for name in [
        "session",
        "__host-session",
        "__Host-",
        "__Host- session",
        "__Host-測試",
    ] {
        assert!(CookieName::new(name).is_err());
    }
    for value in ["", "a b", "a\tb", "a,b", "a;b", "a\\b", "a\"b", "測試"] {
        assert!(CookieValue::new(value).is_err());
    }
    let mut changes = CookieChanges::default();
    changes.clear(session())?;
    assert!(changes.clear(session()).is_err());
    for name in ["__Host-a", "__Host-b", "__Host-c"] {
        changes.clear(CookieName::new(name)?)?;
    }
    assert!(changes.clear(refresh()).is_err());
    assert!(
        changes
            .serialize(&CookiePolicy::default().write(session()), SameSite::Strict)
            .is_err()
    );
    Ok(())
}

#[test]
fn request_cookie_budget_is_bounded() -> Result<(), Box<dyn std::error::Error>> {
    let policy = CookiePolicy::default().read(session());
    let mut headers = HeaderMap::new();
    for _ in 0..4 {
        headers.append(header::COOKIE, HeaderValue::from_static("outside=a"));
    }
    assert!(policy.parse(&headers).is_ok());
    headers.append(header::COOKIE, HeaderValue::from_static("outside=a"));
    assert!(policy.parse(&headers).is_err());
    let max = vec!["outside=a"; 64].join("; ");
    headers.insert(header::COOKIE, HeaderValue::from_str(&max)?);
    assert!(policy.parse(&headers).is_ok());
    headers.append(header::COOKIE, HeaderValue::from_static("outside=a"));
    assert!(policy.parse(&headers).is_err());
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("outside={}", "a".repeat(8192)))?,
    );
    assert!(policy.parse(&headers).is_err());
    Ok(())
}

struct Legacy;

impl CookieAuthenticator for Legacy {
    fn authenticate<'a>(
        &'a self,
        value: &'a CookieValue,
        _client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            if value.expose_secret() != "fixture" {
                return Err(ApiError::unauthorized());
            }
            Principal::new("legacy", [])
        })
    }
}

#[tokio::test]
async fn legacy_verifier_and_context_share_a_bounded_lifetime() -> Result<(), ApiError> {
    let client = crate::policy::resolve_client(local(), &HeaderMap::new(), &[]);
    let value = CookieValue::new("fixture")?;
    let (owner, stop) = tokio::sync::watch::channel(());
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    let context = AuthenticationContext {
        deadline,
        stop,
        mutation: Default::default(),
    };
    let user = Legacy
        .authenticate_with_context(&value, client, context.clone())
        .await?;
    assert_eq!(user.subject(), "legacy");
    assert_eq!(context.deadline(), deadline);
    drop(owner);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), context.cancelled())
            .await
            .is_ok()
    );
    Ok(())
}
