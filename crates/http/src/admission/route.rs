use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use ferrum_config::{ModuleConfig, SameSite};
use ferrum_observability::Identifiers;
use hyper::body::Body as _;
use tokio::time::{Instant, timeout_at};
use tower_http::limit::RequestBodyLimitLayer;

use super::{content_length, drain_limited};
use crate::auth::{AuthHeaders, AuthRequirement, Principal};
use crate::context::{QueryParams, RequestMeta};
use crate::cookie::{CSRF_HEADER, CookieChanges, RequestCookies, invalid_cookie_output};
use crate::endpoint::BodyConsumed;
use crate::policy::OriginPolicy;
use crate::routes::Authenticators;
use crate::{ApiError, ClientInfo, CookiePolicy};

#[derive(Clone)]
pub(crate) struct Admission {
    pub(crate) mutation: crate::context::Mutation,
    pub(crate) ids: Identifiers,
    pub(crate) client: ClientInfo,
    pub(crate) query: QueryParams,
    pub(crate) drain_until: Instant,
    pub(crate) deadline: Instant,
    pub(crate) origin: OriginPolicy,
    pub(crate) allow_credentials: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct RouteName(pub(crate) &'static str);

#[derive(Clone, Copy)]
pub(super) struct BodyLimitRejected;

#[derive(Clone)]
pub(crate) struct RoutePolicy {
    #[cfg(feature = "jwt")]
    pub(crate) jwt: Option<AuthRequirement>,
    #[cfg(feature = "jwt")]
    pub(crate) session_route: bool,
    pub(crate) name: &'static str,
    pub(crate) auth: AuthRequirement,
    pub(crate) cookies: Option<Arc<CookiePolicy>>,
    pub(crate) same_site: SameSite,
    pub(crate) request_limit: usize,
    pub(crate) response_limit: usize,
    pub(crate) module_config: Option<Arc<ModuleConfig>>,
    pub(crate) typed_config: Option<crate::routes::TypedConfig>,
}

struct BoundPolicy {
    policy: RoutePolicy,
    authenticators: Authenticators,
}

impl RoutePolicy {
    pub(crate) fn bind(
        self,
        handler: MethodRouter,
        authenticators: Authenticators,
    ) -> MethodRouter {
        let limit = self.request_limit;
        let bound = Arc::new(BoundPolicy {
            policy: self,
            authenticators,
        });
        handler
            .route_layer(RequestBodyLimitLayer::new(limit))
            .route_layer(from_fn(move |request: Request<Body>, next: Next| {
                let bound = Arc::clone(&bound);
                async move {
                    bound
                        .policy
                        .dispatch(request, next, &bound.authenticators)
                        .await
                }
            }))
    }

    async fn dispatch(
        &self,
        mut request: Request<Body>,
        next: Next,
        authenticators: &Authenticators,
    ) -> Response {
        let Some(admission) = request.extensions_mut().remove::<Admission>() else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        if exceeds_limit(request.headers(), self.request_limit) {
            return reject_length(request, admission.drain_until).await;
        }
        let unsafe_method = !matches!(
            *request.method(),
            axum::http::Method::GET | axum::http::Method::HEAD
        );
        let cookies = match self.request_cookies(request.headers(), &admission, unsafe_method) {
            Ok(cookies) => cookies,
            Err(error) => {
                return drain_rejected(request, admission.drain_until, error.into_response()).await;
            }
        };
        let (_guard, stop) = tokio::sync::watch::channel(());
        let lifetime = crate::AuthenticationContext {
            mutation: admission.mutation.clone(),
            deadline: admission.deadline.into_std(),
            stop,
        };
        let principal = self
            .authorize(
                authenticators,
                request.headers(),
                &admission,
                &cookies,
                &lifetime,
            )
            .await;
        if Instant::now() >= admission.deadline {
            return StatusCode::GATEWAY_TIMEOUT.into_response();
        }
        let mut response = match principal {
            Ok(principal) => {
                request.extensions_mut().insert(RequestMeta {
                    mutation: admission.mutation,
                    lifetime,
                    cookies: self
                        .cookies
                        .as_ref()
                        .map_or_else(RequestCookies::new, |policy| policy.for_handler(cookies)),
                    ids: admission.ids,
                    client: admission.client,
                    query: admission.query,
                    principal,
                    module_config: self.module_config.clone(),
                    typed_config: self.typed_config.clone(),
                    response_limit: self.response_limit,
                });
                next.run(request).await
            }
            Err(error) => {
                drain_rejected(request, admission.drain_until, error.into_response()).await
            }
        };
        self.commit_cookies(&mut response, unsafe_method);
        response.extensions_mut().insert(RouteName(self.name));
        response
    }

    fn request_cookies(
        &self,
        headers: &HeaderMap,
        admission: &Admission,
        unsafe_method: bool,
    ) -> Result<RequestCookies, ApiError> {
        let Some(policy) = &self.cookies else {
            return Ok(RequestCookies::new());
        };
        let cross_origin = matches!(admission.origin, OriginPolicy::AllowCors(_));
        if !admission.client.is_https() || (cross_origin && !admission.allow_credentials) {
            return Err(ApiError::forbidden());
        }
        let cookies = policy.parse(headers)?;
        if unsafe_method && (admission.origin == OriginPolicy::None || !valid_csrf(headers)) {
            return Err(ApiError::forbidden());
        }
        Ok(cookies)
    }

    #[cfg(feature = "jwt")]
    fn conflicts_with_authorization(&self, headers: &HeaderMap) -> bool {
        use axum::http::header::{AUTHORIZATION, COOKIE};

        if !headers.contains_key(AUTHORIZATION) {
            return false;
        }
        let cookie_only = self.jwt.is_none()
            && self
                .cookies
                .as_deref()
                .and_then(CookiePolicy::credential)
                .is_some();
        let mixed = headers.contains_key(COOKIE) && self.name.starts_with("auth.");
        self.session_route || cookie_only || mixed
    }

    async fn authorize(
        &self,
        authenticators: &Authenticators,
        headers: &HeaderMap,
        admission: &Admission,
        cookies: &RequestCookies,
        lifetime: &crate::AuthenticationContext,
    ) -> Result<Option<Principal>, ApiError> {
        #[cfg(feature = "jwt")]
        if authenticators.jwt.is_some() && self.conflicts_with_authorization(headers) {
            return Err(ApiError::unauthorized());
        }
        if self.auth == AuthRequirement::Public {
            return Ok(None);
        }
        #[cfg(feature = "jwt")]
        if let Some(extra) = self.jwt
            && (headers.contains_key(axum::http::header::AUTHORIZATION) || self.cookies.is_none())
        {
            let principal = crate::jwt::authenticate(authenticators, headers, admission).await?;
            Self::check_scope(&principal, extra)?;
            return self.authorized(principal);
        }
        let auth_headers;
        let task = if let Some(name) = self.cookies.as_deref().and_then(CookiePolicy::credential) {
            let authenticator = authenticators
                .cookie
                .as_ref()
                .ok_or_else(invalid_cookie_output)?;
            let value = cookies
                .get(name.as_str())
                .ok_or_else(ApiError::unauthorized)?;
            if value.expose_secret().is_empty() {
                return Err(ApiError::unauthorized());
            }
            authenticator.authenticate_with_context(value, admission.client, lifetime.clone())
        } else {
            let authenticator = authenticators
                .headers
                .as_ref()
                .ok_or_else(invalid_cookie_output)?;
            auth_headers = AuthHeaders::from_header_map(headers);
            authenticator.authenticate(&auth_headers, admission.client)
        };
        let principal = timeout_at(admission.deadline, task).await.map_err(|_| {
            if let Some(code) = admission.mutation.pending() {
                return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code);
            }
            ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                ferrum_error::error_code!("http.timeout"),
            )
        })??;
        self.authorized(principal)
    }

    fn authorized(&self, principal: Principal) -> Result<Option<Principal>, ApiError> {
        Self::check_scope(&principal, self.auth)?;
        Ok(Some(principal))
    }

    fn check_scope(principal: &Principal, requirement: AuthRequirement) -> Result<(), ApiError> {
        if let AuthRequirement::Scope(required) = requirement
            && !principal.has_scope(required)
        {
            return Err(ApiError::forbidden());
        }
        Ok(())
    }

    fn commit_cookies(&self, response: &mut Response, unsafe_method: bool) {
        let success = response.extensions_mut().remove::<CookieChanges>();
        let error = response
            .extensions()
            .get::<ApiError>()
            .map(|error| &error.cookies);
        let changes = if response.status().is_success() {
            success.as_ref()
        } else if response.status().is_client_error() {
            error
        } else {
            None
        };
        let Some(changes) = changes.filter(|changes| !changes.is_empty()) else {
            return;
        };
        let headers = self
            .cookies
            .as_ref()
            .filter(|policy| unsafe_method && policy.can_write())
            .ok_or_else(invalid_cookie_output)
            .and_then(|policy| changes.serialize(policy, self.same_site));
        match headers {
            Ok(headers) => {
                response.extensions_mut().insert(headers);
            }
            Err(error) => {
                let consumed = response.extensions().get::<BodyConsumed>().is_some();
                *response = error.into_response();
                if consumed {
                    response.extensions_mut().insert(BodyConsumed);
                }
            }
        }
    }
}

fn valid_csrf(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CSRF_HEADER).iter();
    values.next().is_some_and(|value| value == "1") && values.next().is_none()
}

pub(crate) async fn fallback(request: Request<Body>, limit: usize, status: StatusCode) -> Response {
    let response = status.into_response();
    let Some(admission) = request.extensions().get::<Admission>() else {
        return response;
    };
    let drain_until = admission.drain_until;
    if exceeds_limit(request.headers(), limit) {
        return reject_length(request, drain_until).await;
    }
    if status == StatusCode::NOT_FOUND {
        let mut response = drain_rejected(request, drain_until, response).await;
        response
            .extensions_mut()
            .insert(RouteName("http.unmatched"));
        return response;
    }
    response
}

fn exceeds_limit(headers: &HeaderMap, limit: usize) -> bool {
    matches!(content_length(headers), Ok(Some(size)) if size > limit as u64)
}

async fn reject_length(request: Request<Body>, drain_until: Instant) -> Response {
    let response = StatusCode::PAYLOAD_TOO_LARGE.into_response();
    let mut response = drain_rejected(request, drain_until, response).await;
    response.extensions_mut().insert(BodyLimitRejected);
    response
}

async fn drain_rejected(
    request: Request<Body>,
    drain_until: Instant,
    mut response: Response,
) -> Response {
    if !request.body().is_end_stream() && drain_limited(request, drain_until).await {
        response.extensions_mut().insert(BodyConsumed);
    }
    response
}
