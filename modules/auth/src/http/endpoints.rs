use ferrum_http::{
    ApiError, CookiePolicy, CookieValue, Endpoint, Reply, RequestContext, ServerError, SessionRoute,
};
use secrecy::SecretString;
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{State, failure, token};
use crate::{AuthError, OperationId, Password, PostgresStore, Session, SessionStore, login};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
struct LoginInput {
    username: String,
    #[serde(deserialize_with = "secret")]
    #[cfg_attr(feature="schema",schema(value_type=String,write_only))]
    password: SecretString,
}

fn secret<'de, D: Deserializer<'de>>(input: D) -> Result<SecretString, D::Error> {
    String::deserialize(input).map(SecretString::from)
}

#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
struct SessionCommand {}

#[derive(Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
struct SessionResult {
    ok: bool,
}

#[derive(Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
struct Identity {
    subject: String,
    scopes: Vec<String>,
}

const IDENTITY_BYTES: usize =
    r#"{"subject":"","scopes":[]}"#.len() + 20 + ferrum_kernel::MAX_PRINCIPAL_SCOPES * (64 + 3) - 1;

#[derive(Clone, Copy)]
enum Action {
    Renew,
    Logout,
    LogoutAll,
}

pub(super) fn build(state: &Arc<State>) -> Result<[Endpoint; 5], ServerError> {
    let shared = state.clone();
    let (method, id, path) = SessionRoute::Login.contract();
    let login = Endpoint::json(method, id, path, move |ctx, input| {
        sign_in(shared.clone(), ctx, input)
    })?
    .public()
    .with_max_request_bytes(4096)?
    .with_cookie_policy(CookiePolicy::default().write(state.name.clone()))?;
    let (method, id, path) = SessionRoute::Me.contract();
    let me = Endpoint::query(method, id, path, |ctx| async move {
        let principal = ctx.principal().ok_or_else(ApiError::unauthorized)?;
        Ok(Reply::ok(Identity {
            subject: principal.subject().to_owned(),
            scopes: principal.scopes().iter().cloned().collect(),
        }))
    })?
    .require_auth()
    .with_min_response_bytes(IDENTITY_BYTES)?
    .with_cookie_policy(CookiePolicy::default().authenticate_with(state.name.clone()))?;
    Ok([
        login,
        me,
        command(state, Action::Renew)?,
        command(state, Action::Logout)?,
        command(state, Action::LogoutAll)?,
    ])
}

fn command(state: &Arc<State>, action: Action) -> Result<Endpoint, ServerError> {
    let (method, id, path) = match action {
        Action::Renew => SessionRoute::Renew,
        Action::Logout => SessionRoute::Logout,
        Action::LogoutAll => SessionRoute::LogoutAll,
    }
    .contract();
    let shared = state.clone();
    let endpoint = Endpoint::json(method, id, path, move |ctx, _: SessionCommand| {
        execute(shared.clone(), ctx, action)
    })?;
    let policy = CookiePolicy::default()
        .read(state.name.clone())
        .write(state.name.clone());
    if matches!(action, Action::Logout) {
        endpoint
            .public()
            .with_max_request_bytes(1024)?
            .with_cookie_policy(policy)
    } else {
        endpoint
            .require_auth()
            .with_max_request_bytes(1024)?
            .with_cookie_policy(policy.authenticate_with(state.name.clone()))
    }
}

#[cfg(feature = "schema")]
fn contract_error(route: &Endpoint) -> ServerError {
    ServerError::invalid_route(
        ferrum_http::RouteDiagnostic::new(ferrum_http::RouteIssue::InvalidContract)
            .with_endpoint(route.id())
            .with_path(route.path()),
    )
}

#[cfg(feature = "schema")]
pub(super) fn describe(
    catalog: &mut ferrum_openapi::Catalog,
    routes: &[Endpoint; 5],
) -> Result<(), ServerError> {
    let [login, me, renew, logout, all] = routes;
    catalog
        .describe::<LoginInput, SessionResult>(login)
        .and_then(|()| catalog.describe_unauthorized(login))
        .map_err(|_| contract_error(login))?;
    catalog
        .describe_get::<Identity>(me)
        .map_err(|_| contract_error(me))?;
    for route in [renew, logout, all] {
        catalog
            .describe::<SessionCommand, SessionResult>(route)
            .map_err(|_| contract_error(route))?;
    }
    Ok(())
}

fn mutation_deadline(parent: Instant) -> Instant {
    let reserve =
        (parent.saturating_duration_since(Instant::now()) / 4).min(Duration::from_millis(500));
    parent.checked_sub(reserve).unwrap_or(parent)
}

async fn pace_denial(start: tokio::time::Instant, deadline: Instant) {
    let target = (start + Duration::from_millis(50)).min(deadline.into());
    tokio::time::sleep_until(target).await;
}

async fn sign_in(
    state: Arc<State>,
    ctx: RequestContext,
    input: LoginInput,
) -> Result<Reply<SessionResult>, ApiError> {
    let start = tokio::time::Instant::now();
    state
        .stats
        .login
        .get_or_init(Default::default)
        .admit(ctx.client())?;
    let name = input.username.parse().map_err(failure)?;
    let password = Password::try_from(input.password).map_err(failure)?;
    let deadline = ctx.lifetime().deadline();
    let (value, digest) = token::generate()?;
    let op = OperationId::generate().map_err(failure)?;
    let store = state.store()?.tracked(op);
    ctx.mark_mutation(ferrum_error::error_code!("auth.result_unknown"));
    let result = login(
        &store,
        &state.passwords,
        &name,
        password,
        digest,
        mutation_deadline(deadline),
    )
    .await;
    if matches!(result, Err(AuthError::Busy)) {
        state
            .stats
            .busy
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if matches!(result, Err(AuthError::Denied)) {
        pace_denial(start, mutation_deadline(deadline)).await;
    }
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
    if current.is_some() {
        ctx.mark_mutation(ferrum_error::error_code!("auth.result_unknown"));
    }
    let write_until = mutation_deadline(deadline);
    match action {
        Action::Renew => {
            let old = current.ok_or_else(ApiError::unauthorized)?;
            let (value, new) = token::generate()?;
            let result = store.rotate(&old, new, write_until).await;
            let session = confirmed(&store, op, deadline, result, &value).await?;
            return issue(&state, value, session);
        }
        Action::Logout => {
            if let Some(key) = current {
                let result = store.revoke(&key, write_until).await;
                revoked(&store, op, deadline, result).await?;
            }
        }
        Action::LogoutAll => {
            let key = current.ok_or_else(ApiError::unauthorized)?;
            let subject = ctx
                .principal()
                .ok_or_else(ApiError::unauthorized)?
                .subject();
            let result = store
                .revoke_matching(&key, Some(subject), write_until)
                .await;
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
    if matches!(result, Err(AuthError::ResultUnknown)) {
        return verify_commit(deadline, store.committed(op, deadline))
            .await
            .map_err(failure);
    }
    result.map_err(failure)
}

async fn verify_commit(
    deadline: Instant,
    lookup: impl Future<Output = Result<bool, AuthError>>,
) -> Result<(), AuthError> {
    if Instant::now() < deadline && matches!(lookup.await, Ok(true)) {
        return Ok(());
    }
    Err(AuthError::ResultUnknown)
}

async fn confirmed(
    store: &PostgresStore<'_>,
    op: OperationId,
    deadline: Instant,
    result: Result<Session, AuthError>,
    value: &CookieValue,
) -> Result<Session, ApiError> {
    if matches!(result, Err(AuthError::ResultUnknown)) {
        verify_commit(deadline, store.committed(op, deadline))
            .await
            .map_err(failure)?;
        let key = token::digest(value).ok_or_else(ApiError::unauthorized)?;
        return store
            .validate(&key, deadline)
            .await
            .map_err(|error| match error {
                AuthError::Denied => ApiError::unauthorized(),
                _ => failure(AuthError::ResultUnknown),
            });
    }
    result.map_err(failure)
}

fn issue(
    state: &State,
    value: CookieValue,
    session: Session,
) -> Result<Reply<SessionResult>, ApiError> {
    let remaining = session.cookie_age(session.last_used).map_err(failure)?;
    Reply::ok(SessionResult { ok: true }).with_cookie(state.name.clone(), value, remaining)
}
