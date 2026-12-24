use super::*;

struct Verifier;

impl CookieAuthenticator for Verifier {
    fn authenticate<'a>(
        &'a self,
        _: &'a CookieValue,
        _: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(async { Err(ApiError::unauthorized()) })
    }

    fn authenticate_with_context<'a>(
        &'a self,
        value: &'a CookieValue,
        _: ClientInfo,
        context: AuthenticationContext,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            let phase = value.expose_secret();
            if phase != "read" {
                context.mark_mutation(error_code!("auth.result_unknown"));
                context.mark_mutation(error_code!("demo.other"));
            }
            if matches!(phase, "confirmed" | "handler") {
                context.confirm_mutation();
            }
            if phase == "handler" {
                return Principal::new("demo", []);
            }
            std::future::pending().await
        })
    }
}

async fn service() -> Result<Service, ServerError> {
    let route =
        Endpoint::public_query(HttpMethod::Get, "demo.account", SESSION, |ctx| async move {
            ctx.mark_mutation(error_code!("demo.result_unknown"));
            std::future::pending::<Result<Reply<bool>, ApiError>>().await
        })?
        .require_auth()
        .with_cookie_policy(CookiePolicy::default().authenticate_with(session()))?;
    let app = Application::default()
        .register(descriptor(), [route])?
        .cookie_authenticator(Verifier)?;
    Service::start(
        app,
        settings(&format!("[runtime]\ndrain_timeout='100ms'\n{CONFIG}")),
    )
    .await
}

fn query(phase: &str) -> Request<Body> {
    let mut req = request(Method::GET, SESSION, None, "");
    req.headers_mut().insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("__Host-session={phase}")).expect("測試 Cookie"),
    );
    req
}

#[tokio::test(start_paused = true)]
async fn timeout_tracks_only_unconfirmed_authentication_or_handler_writes()
-> Result<(), ServerError> {
    let server = service().await?;
    for (phase, status, code) in [
        ("read", 504, "http.timeout"),
        ("pending", 503, "auth.result_unknown"),
        ("confirmed", 504, "http.timeout"),
        ("handler", 503, "demo.result_unknown"),
    ] {
        let response = respond(&server, query(phase)).await;
        assert_eq!(response.status(), status, "{phase}");
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert!(!response.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(
            json(response).await.get("code").and_then(|v| v.as_str()),
            Some(code)
        );
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn cancelled_generation_preserves_the_authentication_write_code() -> Result<(), ServerError> {
    let mut server = service().await?;
    let gate = server.gate.clone();
    let (response, shutdown) =
        tokio::join!(biased; gate.respond(query("pending"),ids(),local()),server.shutdown());
    shutdown?;
    assert_eq!(response.status(), 503);
    assert_eq!(
        json(response).await.get("code").and_then(|v| v.as_str()),
        Some("auth.result_unknown")
    );
    Ok(())
}
