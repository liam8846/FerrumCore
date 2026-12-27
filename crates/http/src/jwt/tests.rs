use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::{Endpoint, fixtures::settings};
use proptest::prelude::*;

async fn active_verifier() -> Result<Arc<Access>, Box<dyn std::error::Error>> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("缺少框架目錄")?
        .join("jwt/examples");
    let path = directory.join("public.json");
    let end = Instant::now() + Duration::from_secs(3);
    let jobs = Arc::new(Blocking::new(1)?);
    let verifier = jobs
        .run(end, move || Verifier::load_blocking(&path, end))
        .await??;
    Ok(Arc::new(Access {
        generation: NonZeroU64::MIN,
        verifier,
        directory,
        jobs,
    }))
}

async fn custom_auth_app(
    observed: Arc<AtomicUsize>,
) -> Result<crate::Application, Box<dyn std::error::Error>> {
    use crate::{Application, HttpMethod, Reply, authenticator_fn};
    use ferrum_kernel::{ModuleDescriptor, Version};
    let module =
        |name: &str| ModuleDescriptor::new(name.parse()?, "測試", Version::new(1, 0, 0), "路由");
    let custom = Endpoint::query(
        HttpMethod::Get,
        "auth.orders",
        "/api/v1/orders",
        |_| async { Ok(Reply::ok(1u8)) },
    )?
    .require_scope("orders.read")?;
    let alternate = Endpoint::query(HttpMethod::Get, "auth.me", "/api/v1/profile", |_| async {
        Ok(Reply::ok(1u8))
    })?
    .require_scope("orders.read")?;
    let login = Endpoint::json(
        HttpMethod::Post,
        "auth.login",
        "/api/auth/login",
        |_, v: u8| async move { Ok(Reply::ok(v)) },
    )?;
    let bearer = Endpoint::query(HttpMethod::Get, "jwt.me", "/api/v1/jwt/me", |_| async {
        Ok(Reply::ok(1u8))
    })?
    .require_auth()
    .with_jwt()?;
    let mut app = Application::default()
        .register(module("auth")?, [custom, alternate, login])?
        .register(module("jwt")?, [bearer])?
        .authenticator(authenticator_fn(move |headers: AuthHeaders, _| {
            observed.fetch_add(1, Ordering::Relaxed);
            async move {
                match headers.bearer_token() {
                    Some("reader") => Principal::new("reader", ["orders.read".into()]),
                    Some("guest") => Principal::new("guest", []),
                    _ => Err(ApiError::unauthorized()),
                }
            }
        }))?;
    app.authenticators.jwt = Some(active_verifier().await?);
    Ok(app)
}

#[tokio::test]
async fn session_namespace_does_not_shadow_custom_header_authentication()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        fixtures::{ids, local},
        service::Service,
    };
    use axum::{body::Body, http::Request};
    let calls = Arc::new(AtomicUsize::new(0));
    let app = custom_auth_app(calls.clone()).await?;
    let cfg = settings(
        "[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.jwt]\nenabled=true\ngeneration=1\n[modules.auth]\nenabled=true",
    );
    let mut service = Service::start(app, cfg).await?;
    for (path, token, expected) in [
        ("/api/auth/login", "reader", 401),
        ("/api/v1/jwt/me", "reader", 401),
        ("/api/v1/orders", "other", 401),
        ("/api/v1/orders", "guest", 403),
        ("/api/v1/orders", "reader", 200),
        ("/api/v1/profile", "reader", 200),
    ] {
        let request = if path == "/api/auth/login" {
            Request::post(path).header("content-type", "application/json")
        } else {
            Request::get(path)
        }
        .header("host", "localhost")
        .header("x-forwarded-proto", "https")
        .header("authorization", format!("Bearer {token}"))
        .body(if path == "/api/auth/login" {
            Body::from("1")
        } else {
            Body::empty()
        })?;
        let response = service.gate.respond(request, ids(), local()).await;
        assert_eq!(response.status(), expected, "{path}");
    }
    let mixed = Request::get("/api/v1/orders")
        .header("host", "localhost")
        .header("x-forwarded-proto", "https")
        .header("authorization", "Bearer reader")
        .header("cookie", "__Host-session=invalid")
        .body(Body::empty())?;
    assert_eq!(
        service.gate.respond(mixed, ids(), local()).await.status(),
        401
    );
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    service.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn missing_authorization_respects_the_selected_route_without_fallback()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        fixtures::{ids, local},
        service::Service,
    };
    use axum::{body::Body, http::Request};
    let calls = Arc::new(AtomicUsize::new(0));
    let app = custom_auth_app(calls.clone()).await?;
    let cfg = settings(
        "[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.jwt]\nenabled=true\ngeneration=1\n[modules.auth]\nenabled=true",
    );
    let mut service = Service::start(app, cfg).await?;
    let login = Request::post("/api/auth/login")
        .header("host", "localhost")
        .header("x-forwarded-proto", "https")
        .header("content-type", "application/json")
        .body(Body::from("1"))?;
    let response = service.gate.respond(login, ids(), local()).await;
    assert_eq!(response.status(), 200);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for (path, expected_calls) in [("/api/v1/jwt/me", 0), ("/api/v1/orders", 1)] {
        let request = Request::get(path)
            .header("host", "localhost")
            .header("x-forwarded-proto", "https")
            .body(Body::empty())?;
        let response = service.gate.respond(request, ids(), local()).await;
        assert_eq!(response.status(), 401, "{path}");
        assert_eq!(calls.load(Ordering::Relaxed), expected_calls, "{path}");
    }
    service.shutdown().await?;
    Ok(())
}

#[test]
fn bearer_scope_is_additive_and_never_applies_to_session_requests() -> Result<(), ServerError> {
    use crate::{AuthRequirement, CookieName, CookiePolicy, HttpMethod, Reply};
    let route = Endpoint::query(HttpMethod::Get, "demo.read", "/api/v1/demo", |_| async {
        Ok(Reply::ok(1u8))
    })?;
    assert!(route.clone().with_jwt_scope("identity.read").is_err());
    let name = CookieName::new("__Host-session").expect("合法 Cookie 名稱");
    let endpoint = route
        .require_auth()
        .with_cookie_policy(CookiePolicy::default().authenticate_with(name))?;
    assert!(endpoint.clone().with_jwt_scope("IDENTITY").is_err());
    let shared = endpoint.with_jwt_scope("identity.read")?;
    assert!(shared.clone().with_jwt().is_err());
    assert!(shared.clone().with_jwt_scope("other").is_err());
    assert_eq!(shared.auth(), AuthRequirement::Authenticated);
    let stricter = shared.require_scope("extra")?;
    assert_eq!(stricter.auth(), AuthRequirement::Scope("extra"));
    assert_eq!(
        stricter.jwt_requirement(),
        Some(AuthRequirement::Scope("identity.read"))
    );
    Ok(())
}

#[test]
fn grant_limits_are_inclusive_and_bad_fields_reject_the_whole_file() {
    let scopes: Vec<_> = (0..64).map(|index| format!("r{index}")).collect();
    let entry = |i: usize| serde_json::json!({"sub":"a".repeat(120),"jti":format!("{i:0128}"),"expires":1,"scopes":scopes});
    let parse = |entries: Vec<serde_json::Value>| {
        let doc = serde_json::json!({"issuer":"i".repeat(256),"audience":"a","entries":entries});
        parse_grants(&doc.to_string()).is_ok()
    };
    let minimum =
        |i: usize| serde_json::json!({"sub":"a","jti":format!("{i:016}"),"expires":1,"scopes":[]});
    assert!(parse(vec![entry(0)]));
    assert!(parse((0..256).map(minimum).collect()));
    assert!(!parse((0..257).map(minimum).collect()));
    assert!(!parse(vec![entry(0), entry(0)]));
    for (field, value) in [
        ("sub", serde_json::json!("x".repeat(121))),
        ("sub", serde_json::json!("x\n")),
        ("jti", serde_json::json!("y".repeat(129))),
        ("jti", serde_json::json!("y".repeat(15))),
        ("jti", serde_json::json!("x invalid identifier")),
        ("expires", serde_json::json!(0)),
        ("scopes", serde_json::json!(["*"])),
        (
            "scopes",
            serde_json::json!((0..65).map(|i| format!("r{i}")).collect::<Vec<_>>()),
        ),
        ("other", serde_json::json!(1)),
    ] {
        let mut invalid = entry(1);
        invalid
            .as_object_mut()
            .expect("授權物件")
            .insert(field.into(), value);
        assert!(!parse(vec![entry(0), invalid]));
    }
}

proptest::proptest! {
    #[test]
    fn grant_identifiers_require_the_same_alphabet_as_claims(
        bytes in proptest::collection::vec(prop_oneof![b'A'..=b'Z', b'a'..=b'z', b'0'..=b'9', Just(b'.'), Just(b'-'), Just(b'_')],16..=128),
        bad in any::<char>(),
    ) {
        prop_assume!(!bad.is_ascii_alphanumeric() && !matches!(bad,'.'|'-'|'_'));
        let value=String::from_utf8(bytes).expect("測試資料為 ASCII");
        proptest::prop_assert!(identifier(&value,16..=128));
        let polluted=format!("{value}{bad}");
        proptest::prop_assert!(!identifier(&polluted,16..=128));
    }
}

#[test]
fn positional_grant_entries_and_repeated_scopes_are_never_accepted() {
    let parse = |entry: serde_json::Value| {
        let line = serde_json::json!({"issuer":"issuer","audience":"api","entries":[entry]});
        serde_json::from_str::<Grants>(&line.to_string()).is_ok()
    };
    let id = "sample-identifier";
    let entry =
        |scopes: Vec<&str>| serde_json::json!({"sub":"one","jti":id,"expires":400,"scopes":scopes});
    assert!(parse(entry(vec!["identity.read"])));
    assert_eq!(
        [
            parse(serde_json::json!(["one", id, 400, ["identity.read"]])),
            parse(entry(vec!["identity.read", "identity.read"])),
        ],
        [false, false]
    );
}

#[tokio::test]
async fn disabled_jwt_has_no_authority_and_does_not_load_keys() -> Result<(), ServerError> {
    let off = settings("[modules.jwt]\nenabled=false");
    let enabled = settings("[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.jwt]\nenabled=true");
    assert!(
        prepare(
            Authenticators::default(),
            &off,
            Instant::now() + off.prepare_timeout()
        )
        .await?
        .jwt
        .is_none()
    );
    assert!(
        prepare(
            Authenticators::default(),
            &enabled,
            Instant::now() + enabled.prepare_timeout()
        )
        .await
        .is_err()
    );
    let keys = std::collections::BTreeMap::from([(
        "jwt".parse()?,
        vec![
            Endpoint::query(
                crate::HttpMethod::Get,
                "jwt.me",
                "/api/v1/jwt/me",
                |_| async { Ok(crate::Reply::ok(1u8)) },
            )?
            .require_auth()
            .with_jwt()?,
        ],
    )]);
    assert!(requires_restart(&keys, &off, &enabled));
    assert!(requires_restart(&keys, &enabled, &off));
    for list in [
        "",
        "'0.0.0.0/0'",
        "'::/0'",
        "'0.0.0.0/1','128.0.0.0/1'",
        "'::/1','8000::/1'",
    ] {
        let invalid = settings(&format!(
            "[http]\ntrusted_proxies=[{list}]\n[modules.jwt]\nenabled=true\ngeneration=1"
        ));
        assert!(matches!(
            crate::routes::check_endpoint_coverage(&keys, &invalid, &Authenticators::default()),
            Err(ServerError::Argument)
        ));
        assert!(matches!(
            prepare(
                Authenticators::default(),
                &invalid,
                Instant::now() + invalid.prepare_timeout()
            )
            .await,
            Err(ServerError::Argument)
        ));
    }
    crate::routes::check_endpoint_coverage(&keys, &enabled, &Authenticators::default())?;
    let endpoint = Endpoint::query(
        crate::HttpMethod::Get,
        "demo.read",
        "/api/v1/demo",
        |_| async { Ok(crate::Reply::ok(1u8)) },
    )?;
    assert!(endpoint.clone().with_jwt().is_err());
    let auth = endpoint.require_auth().with_jwt()?;
    assert!(auth.accepts_jwt());
    assert!(auth.with_jwt().is_err());
    Ok(())
}
