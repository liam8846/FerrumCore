use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use ferrum_config::ModuleConfig;
use ferrum_observability::Identifiers;
use hyper::body::Body as _;
use tokio::time::{Instant, timeout_at};
use tower_http::limit::RequestBodyLimitLayer;

use super::{content_length, drain_limited};
use crate::auth::{AuthHeaders, AuthRequirement, Authenticator, Principal};
use crate::context::{QueryParams, RequestMeta, SuccessStatus};
use crate::endpoint::BodyConsumed;
use crate::{ApiError, ClientInfo};

#[derive(Clone)]
pub(crate) struct Admission {
    pub(crate) ids: Identifiers,
    pub(crate) client: ClientInfo,
    pub(crate) query: QueryParams,
    pub(crate) start: Instant,
    pub(crate) deadline: Instant,
}

#[derive(Clone, Copy)]
pub(super) struct RouteName(pub(super) &'static str);

#[derive(Clone, Copy)]
pub(super) struct BodyLimitRejected;

#[derive(Clone)]
pub(crate) struct RoutePolicy {
    pub(crate) name: &'static str,
    pub(crate) auth: AuthRequirement,
    pub(crate) request_limit: usize,
    pub(crate) response_limit: usize,
    pub(crate) default_status: SuccessStatus,
    pub(crate) module_config: Option<Arc<ModuleConfig>>,
}

impl RoutePolicy {
    pub(crate) fn bind(
        self,
        handler: MethodRouter,
        authenticator: Option<Arc<dyn Authenticator>>,
    ) -> MethodRouter {
        handler
            .route_layer(RequestBodyLimitLayer::new(self.request_limit))
            .route_layer(from_fn(move |request: Request<Body>, next: Next| {
                let policy = self.clone();
                let authenticator = authenticator.clone();
                async move {
                    policy
                        .dispatch(request, next, authenticator.as_deref())
                        .await
                }
            }))
    }

    async fn dispatch(
        &self,
        mut request: Request<Body>,
        next: Next,
        authenticator: Option<&dyn Authenticator>,
    ) -> Response {
        let Some(admission) = request.extensions_mut().remove::<Admission>() else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        if exceeds_limit(request.headers(), self.request_limit) {
            return reject_length(request, admission.start).await;
        }
        let principal = authorize(self.auth, authenticator, request.headers(), &admission).await;
        let mut response = match principal {
            Ok(principal) => {
                request.extensions_mut().insert(RequestMeta {
                    ids: admission.ids,
                    client: admission.client,
                    query: admission.query,
                    principal,
                    module_config: self.module_config.clone(),
                    response_limit: self.response_limit,
                    default_status: self.default_status,
                });
                next.run(request).await
            }
            Err(response) => drain_rejected(request, admission.start, response).await,
        };
        response.extensions_mut().insert(RouteName(self.name));
        response
    }
}

async fn authorize(
    requirement: AuthRequirement,
    authenticator: Option<&dyn Authenticator>,
    headers: &HeaderMap,
    admission: &Admission,
) -> Result<Option<Principal>, Response> {
    if requirement == AuthRequirement::Public {
        return Ok(None);
    }
    let Some(authenticator) = authenticator else {
        return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
    };
    let headers = AuthHeaders::from_header_map(headers);
    let principal = timeout_at(
        admission.deadline,
        authenticator.authenticate(&headers, admission.client),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ferrum_error::error_code!("http.timeout"),
        )
        .into_response()
    })?
    .map_err(ApiError::into_response)?;
    if let AuthRequirement::Scope(required) = requirement
        && !principal.has_scope(required)
    {
        return Err(ApiError::forbidden().into_response());
    }
    Ok(Some(principal))
}

pub(crate) async fn fallback(request: Request<Body>, limit: usize, status: StatusCode) -> Response {
    let response = status.into_response();
    let Some(admission) = request.extensions().get::<Admission>() else {
        return response;
    };
    let start = admission.start;
    if exceeds_limit(request.headers(), limit) {
        return reject_length(request, start).await;
    }
    if status == StatusCode::NOT_FOUND {
        let mut response = drain_rejected(request, start, response).await;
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

async fn reject_length(request: Request<Body>, start: Instant) -> Response {
    let response = StatusCode::PAYLOAD_TOO_LARGE.into_response();
    let mut response = drain_rejected(request, start, response).await;
    response.extensions_mut().insert(BodyLimitRejected);
    response
}

async fn drain_rejected(
    request: Request<Body>,
    start: Instant,
    mut response: Response,
) -> Response {
    if !request.body().is_end_stream() && drain_limited(request, start).await {
        response.extensions_mut().insert(BodyConsumed);
    }
    response
}
