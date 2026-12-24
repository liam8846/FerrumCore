use ferrum_http::{
    ApiError, CookiePolicy, CookieValue, Endpoint, HttpMethod, Reply, RequestContext, ServerError,
};
use secrecy::SecretString;
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{State, failure, token};
use crate::{AuthError, OperationId, Password, PostgresStore, Session, SessionStore, login};

#[derive(Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
struct LoginInput {
    username: String,
    #[serde(deserialize_with = "secret")]
    #[cfg_attr(feature="openapi",schema(value_type=String,write_only))]
    password: SecretString,
}

fn secret<'de, D: Deserializer<'de>>(input: D) -> Result<SecretString, D::Error> {
    String::deserialize(input).map(SecretString::from)
}

#[derive(Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
struct SessionCommand {}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct SessionResult {
    ok: bool,
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct Identity {
    subject: String,
    scopes: Vec<String>,
}

#[derive(Clone, Copy)]
enum Action {
    Renew,
    Logout,
    LogoutAll,
}

pub(super) fn build(state: &Arc<State>) -> Result<[Endpoint; 5], ServerError> {
    let shared = state.clone();
    let login = Endpoint::public_json_with_context(
        HttpMethod::Post,
        "auth.login",
        "/api/auth/login",
        move |ctx, input| sign_in(shared.clone(), ctx, input),
    )?
    .with_max_request_bytes(4096)?
    .with_cookie_policy(CookiePolicy::default().write(state.name.clone()))?;
    let me = Endpoint::public_query(
        HttpMethod::Get,
        "auth.me",
        "/api/auth/me",
        |ctx| async move {
            let principal = ctx.principal().ok_or_else(ApiError::unauthorized)?;
            Ok(Reply::ok(Identity {
                subject: principal.subject().to_owned(),
                scopes: principal.scopes().iter().cloned().collect(),
            }))
        },
    )?
    .require_auth()
    .with_cookie_policy(CookiePolicy::default().authenticate_with(state.name.clone()))?;
    Ok([
        login,
        me,
        command(state, Action::Renew, "auth.renew", "/api/auth/renew")?,
        command(state, Action::Logout, "auth.logout", "/api/auth/logout")?,
        command(
            state,
            Action::LogoutAll,
            "auth.logout_all",
            "/api/auth/logout-all",
        )?,
    ])
}

fn command(
    state: &Arc<State>,
    action: Action,
    id: &'static str,
    path: &'static str,
) -> Result<Endpoint, ServerError> {
    let shared = state.clone();
    let endpoint = Endpoint::public_json_with_context(
        HttpMethod::Post,
        id,
        path,
        move |ctx, _: SessionCommand| execute(shared.clone(), ctx, action),
    )?
    .with_max_request_bytes(1024)?;
    let policy = CookiePolicy::default()
        .read(state.name.clone())
        .write(state.name.clone());
    if matches!(action, Action::Logout) {
        endpoint.with_cookie_policy(policy)
    } else {
        endpoint
            .require_auth()
            .with_cookie_policy(policy.authenticate_with(state.name.clone()))
    }
}

#[cfg(feature = "openapi")]
pub(super) fn describe(
    catalog: &mut ferrum_openapi::Catalog,
    routes: &[Endpoint; 5],
) -> Result<(), ServerError> {
    let [login, me, renew, logout, all] = routes;
    catalog
        .describe::<LoginInput, SessionResult>(login)
        .map_err(|_| ServerError::InvalidRoute)?;
    catalog
        .describe_get::<Identity>(me)
        .map_err(|_| ServerError::InvalidRoute)?;
    for route in [renew, logout, all] {
        catalog
            .describe::<SessionCommand, SessionResult>(route)
            .map_err(|_| ServerError::InvalidRoute)?;
    }
    Ok(())
}

async fn sign_in(
    state: Arc<State>,
    ctx: RequestContext,
    input: LoginInput,
) -> Result<Reply<SessionResult>, ApiError> {
    state.limit.admit(ctx.client())?;
    let name = input.username.parse().map_err(failure)?;
    let password = Password::try_from(input.password).map_err(failure)?;
    let deadline = ctx.lifetime().deadline();
    let (value, digest) = token::generate()?;
    let op = OperationId::generate().map_err(failure)?;
    let store = state.store()?.tracked(op);
    let result = login(&store, &state.passwords, &name, password, digest, deadline).await;
    let session = confirmed(&store, op, deadline, result, &value).await?;
    issue(&state, value, session)
}

async fn execute(
    state: Arc<State>,
    ctx: RequestContext,
    action: Action,
) -> Result<Reply<SessionResult>, ApiError> {
    let current = ctx.cookie(&state.name).and_then(token::digest);
    let deadline = ctx.lifetime().deadline();
    let op = OperationId::generate().map_err(failure)?;
    let store = state.store()?.tracked(op);
    match action {
        Action::Renew => {
            let old = current.ok_or_else(ApiError::unauthorized)?;
            let (value, new) = token::generate()?;
            let result = store.rotate(&old, new, deadline).await;
            let session = confirmed(&store, op, deadline, result, &value).await?;
            return issue(&state, value, session);
        }
        Action::Logout => {
            if let Some(key) = current {
                let result = store.revoke(&key, deadline).await;
                revoked(&store, op, deadline, result).await?;
            }
        }
        Action::LogoutAll => {
            let key = current.ok_or_else(ApiError::unauthorized)?;
            let result = store.revoke_all(&key, deadline).await;
            revoked(&store, op, deadline, result).await?;
        }
    }
    Reply::ok(SessionResult { ok: true }).clear_cookie(state.name.clone())
}

async fn revoked(
    store: &PostgresStore<'_>,
    op: OperationId,
    deadline: Instant,
    result: Result<(), AuthError>,
) -> Result<(), ApiError> {
    if matches!(result, Err(AuthError::ResultUnknown))
        && Instant::now() < deadline
        && store.committed(op, deadline).await.map_err(failure)?
    {
        return Ok(());
    }
    result.map_err(failure)
}

async fn confirmed(
    store: &PostgresStore<'_>,
    op: OperationId,
    deadline: Instant,
    result: Result<Session, AuthError>,
    value: &CookieValue,
) -> Result<Session, ApiError> {
    if matches!(result, Err(AuthError::ResultUnknown))
        && Instant::now() < deadline
        && store.committed(op, deadline).await.map_err(failure)?
    {
        let key = token::digest(value).ok_or_else(ApiError::unauthorized)?;
        return store.validate(&key, deadline).await.map_err(failure);
    }
    result.map_err(failure)
}

fn issue(
    state: &State,
    value: CookieValue,
    session: Session,
) -> Result<Reply<SessionResult>, ApiError> {
    let elapsed = session
        .last_used
        .duration_since(session.created)
        .map_err(|_| ApiError::unauthorized())?;
    let remaining = Duration::from_secs(43200).saturating_sub(elapsed).as_secs();
    if remaining == 0 {
        return Err(ApiError::unauthorized());
    }
    Reply::ok(SessionResult { ok: true }).with_cookie(
        state.name.clone(),
        value,
        Duration::from_secs(remaining),
    )
}
