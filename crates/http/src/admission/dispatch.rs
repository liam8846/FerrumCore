use std::net::IpAddr;

#[cfg(feature = "redis")]
use axum::http::Method;
use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::IntoResponse,
};
use ferrum_observability::Identifiers;
use tokio::time::Instant;

use super::limit;
#[cfg(feature = "redis")]
use super::queue_until;
use super::{
    CorsResponse, DispatchContext, DispatchOutcome, Gate, dispatch_outcome, drain_on_reject,
    drain_until, preflight_response, rejection, request_origin,
};
use crate::ClientInfo;
use crate::context::QueryParams;
use crate::policy::OriginPolicy;
use crate::routes::Routes;

struct PendingDispatch {
    deadline: Instant,
    ids: Identifiers,
    client: ClientInfo,
    origin: OriginPolicy,
    allow_credentials: bool,
    https: bool,
    cors: Option<CorsResponse>,
}

impl Gate {
    pub(super) async fn dispatch(
        &self,
        request: Request<Body>,
        ids: Identifiers,
        start: Instant,
        peer_ip: IpAddr,
        body_pending: &mut bool,
    ) -> Result<DispatchOutcome, (StatusCode, bool)> {
        if let Err(status) = self.inspect_frame(&request) {
            return Err((status, false));
        }
        let _admission = self
            .waiting
            .try_acquire()
            .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, false))?;
        let mut lease = self
            .reader
            .acquire()
            .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, false))?;
        let deadline = start + lease.data().settings.request_timeout();
        let (client, origin_policy) = request_origin(&request, peer_ip, &lease.data().settings)?;
        let https = client.is_https();
        let allow_credentials = https && lease.data().settings.allow_credentials();
        let cors = CorsResponse::for_origin(&origin_policy, allow_credentials);
        let preflight = matches!(origin_policy, OriginPolicy::Preflight(_));
        let source = match self.check_source(request.uri().path(), client, preflight, &lease) {
            Ok(source) => source,
            Err(status) => {
                drain_on_reject(request, drain_until(start, deadline), body_pending).await;
                return Ok(dispatch_outcome(rejection(status), cors, https));
            }
        };
        #[cfg(feature = "redis")]
        if let Some(response) = self
            .distributed(
                request.uri().path(),
                request.method() == Method::POST,
                client.client_ip(),
                queue_until(start, deadline),
                &mut lease,
            )
            .await
        {
            drop(source);
            drain_on_reject(request, drain_until(start, deadline), body_pending).await;
            return Ok(dispatch_outcome(response, cors, https));
        }
        let pending = PendingDispatch {
            deadline,
            ids,
            client,
            origin: origin_policy,
            allow_credentials,
            https,
            cors,
        };
        if preflight {
            return Ok(self
                .dispatch_preflight(request, &lease, source, pending)
                .await);
        }
        Ok(self
            .dispatch_admitted(request, start, body_pending, &mut lease, source, pending)
            .await)
    }

    async fn dispatch_preflight(
        &self,
        request: Request<Body>,
        lease: &ferrum_runtime::Lease<Routes>,
        source: Option<limit::SourcePermit<'_>>,
        pending: PendingDispatch,
    ) -> DispatchOutcome {
        let OriginPolicy::Preflight(origin) = pending.origin else {
            return dispatch_outcome(
                StatusCode::BAD_REQUEST.into_response(),
                pending.cors,
                pending.https,
            );
        };
        let response = preflight_response(
            &origin,
            &lease.data().router,
            request,
            pending.allow_credentials,
        )
        .await;
        if response.status().is_success() {
            if let Err(status) = commit_source(source) {
                return dispatch_outcome(rejection(status), pending.cors, pending.https);
            }
        } else {
            drop(source);
        }
        DispatchOutcome {
            name: "http.preflight",
            response,
            https: pending.https,
            cors: None,
        }
    }

    async fn dispatch_admitted(
        &self,
        request: Request<Body>,
        start: Instant,
        body_pending: &mut bool,
        lease: &mut ferrum_runtime::Lease<Routes>,
        source: Option<limit::SourcePermit<'_>>,
        pending: PendingDispatch,
    ) -> DispatchOutcome {
        let query = match QueryParams::parse(request.uri().query()) {
            Ok(query) => query,
            Err(status) => {
                drop(source);
                return dispatch_outcome(status.into_response(), pending.cors, pending.https);
            }
        };
        if let Err(status) = self.check_admission(lease, &request) {
            drop(source);
            drain_on_reject(request, drain_until(start, pending.deadline), body_pending).await;
            return dispatch_outcome(rejection(status), pending.cors, pending.https);
        }
        if let Err(status) = commit_source(source) {
            drain_on_reject(request, drain_until(start, pending.deadline), body_pending).await;
            return dispatch_outcome(rejection(status), pending.cors, pending.https);
        }
        let response = self
            .dispatch_route(
                request,
                start,
                lease,
                DispatchContext {
                    deadline: pending.deadline,
                    ids: pending.ids,
                    client: pending.client,
                    query,
                    origin: pending.origin,
                    allow_credentials: pending.allow_credentials,
                },
            )
            .await
            .unwrap_or_else(IntoResponse::into_response);
        dispatch_outcome(response, pending.cors, pending.https)
    }
}

fn commit_source(source: Option<limit::SourcePermit<'_>>) -> Result<(), StatusCode> {
    source.map_or(Ok(()), limit::SourcePermit::commit)
}
