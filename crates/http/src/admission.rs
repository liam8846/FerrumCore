use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use ferrum_observability::Identifiers;
use ferrum_runtime::Reader;
use hyper::body::Body as _;
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};
use tower::ServiceExt;

use crate::ClientInfo;
use crate::context::QueryParams;
use crate::cookie::CSRF_HEADER;
use crate::endpoint::{BodyConsumed, MAX_REQUEST_LIMIT};
use crate::integration::{Observer, Timing};
use crate::policy::{
    OriginPolicy, apply_cors_headers, check_origin, resolve_client, valid_host, vary,
};
use crate::problem::finalize;
use crate::routes::Routes;

mod limit;
pub use limit::LoginLimit;
pub(crate) mod route;
#[cfg(test)]
mod source_tests;

use route::{Admission, RouteName};

#[cfg(test)]
mod tests;

struct DispatchContext {
    deadline: Instant,
    ids: Identifiers,
    client: ClientInfo,
    query: QueryParams,
    origin: OriginPolicy,
    allow_credentials: bool,
}

struct DispatchOutcome {
    name: &'static str,
    response: Response,
    https: bool,
    cors: Option<CorsResponse>,
}

struct CorsResponse {
    origin: String,
    credentials: bool,
}

impl CorsResponse {
    fn for_origin(policy: &OriginPolicy, credentials: bool) -> Option<Self> {
        match policy {
            OriginPolicy::AllowCors(origin) | OriginPolicy::Preflight(origin) => Some(Self {
                origin: origin.clone(),
                credentials,
            }),
            _ => None,
        }
    }
}

pub(crate) struct Gate {
    #[cfg(feature = "http2")]
    pub(crate) http2: bool,
    reader: Reader<Routes>,
    namespace: &'static str,
    waiting: Semaphore,
    running: Arc<Semaphore>,
    limits: limit::Limits,
    observer: Option<Observer>,
}

impl Gate {
    #[cfg(feature = "http2")]
    pub(crate) fn accepts_peer(&self, peer: IpAddr) -> bool {
        self.reader.acquire().is_ok_and(|lease| {
            lease
                .data()
                .settings
                .trusted_proxies()
                .iter()
                .any(|net| net.contains(peer))
        })
    }

    pub(crate) fn publish_limits(&self) -> Result<(), crate::ServerError> {
        let lease = self.reader.acquire()?;
        self.limits.publish(
            &lease.data().settings,
            lease.generation(),
            lease.published_at(),
        );
        Ok(())
    }

    pub(crate) fn new(
        reader: Reader<Routes>,
        capacity: usize,
        settings: &ferrum_config::Settings,
        stats: Arc<crate::RateLimitStats>,
        namespace: &'static str,
        observer: Option<Observer>,
        #[cfg(feature = "http2")] http2: bool,
    ) -> Self {
        Self {
            reader,
            namespace,
            observer,
            #[cfg(feature = "http2")]
            http2,
            waiting: Semaphore::new(capacity + 32),
            running: Arc::new(Semaphore::new(capacity)),
            limits: limit::Limits::new(settings, stats),
        }
    }

    pub(crate) async fn respond(
        &self,
        request: Request<Body>,
        ids: Identifiers,
        peer_ip: IpAddr,
    ) -> Response {
        let start = Instant::now();
        let timing = self
            .observer
            .as_ref()
            .map(|observer| Timing::new(observer, start));
        let accept_language = request.headers().get(header::ACCEPT_LANGUAGE).cloned();
        let mut body_pending = !request.body().is_end_stream();
        let preflight = request.method() == Method::OPTIONS;
        let (outcome, https, cors) = match self
            .dispatch(request, ids, start, peer_ip, &mut body_pending)
            .await
        {
            Ok(out) => ((out.name, out.response), out.https, out.cors),
            Err((status, https)) => (("http.rejected", status.into_response()), https, None),
        };
        let (name, response) = outcome;
        let close = body_pending && response.extensions().get::<BodyConsumed>().is_none();
        let mut response = finalize(
            response,
            ids,
            accept_language.as_ref(),
            self.namespace,
            https,
        );
        let headers = response.headers_mut();
        vary(headers, "Origin");
        if preflight {
            vary(headers, "Access-Control-Request-Method");
            vary(headers, "Access-Control-Request-Headers");
        }
        if let Some(cors) = cors {
            let _ = apply_cors_headers(headers, &cors.origin, None, cors.credentials);
        }
        if close {
            response.headers_mut().insert(
                header::CONNECTION,
                header::HeaderValue::from_static("close"),
            );
        }
        if let Some(timing) = timing {
            timing.finish(response.status().as_u16());
        }
        ferrum_observability::request(ids, name, response.status().as_u16(), start.elapsed());
        response
    }

    fn inspect_frame(&self, request: &Request<Body>) -> Result<(), StatusCode> {
        let headers = request.headers();
        #[cfg(feature = "http2")]
        if self.http2 && (headers.len() > 64 || request.method() == Method::CONNECT) {
            return Err(StatusCode::BAD_REQUEST);
        }
        if headers.get_all(header::CONTENT_TYPE).iter().count() > 1 {
            return Err(StatusCode::BAD_REQUEST);
        }
        if headers.contains_key(header::CONTENT_ENCODING) {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        if let Some(size) = content_length(headers)?
            && size > MAX_REQUEST_LIMIT as u64
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        Ok(())
    }

    fn check_source(
        &self,
        path: &str,
        client: ClientInfo,
        preflight: bool,
        lease: &ferrum_runtime::Lease<Routes>,
    ) -> Result<(), StatusCode> {
        if client.proxy_fallback {
            self.limits.proxy_fallback();
        }
        if is_probe(path) {
            return Ok(());
        }
        let settings = &lease.data().settings;
        self.limits.source(
            client.client_ip(),
            settings,
            lease.generation(),
            lease.published_at(),
        )?;
        if preflight {
            self.limits
                .shared(settings, lease.generation(), true, lease.published_at())?;
        }
        Ok(())
    }

    #[cfg(feature = "redis")]
    async fn distributed(
        &self,
        path: &str,
        post: bool,
        ip: IpAddr,
        deadline: Instant,
        lease: &mut ferrum_runtime::Lease<Routes>,
    ) -> Option<Response> {
        use ferrum_error::FerrumError;
        let quotas = self.limits.distributed()?;
        if is_probe(path) {
            return None;
        }
        let login = post && path == crate::SessionRoute::Login.contract().2;
        let result = tokio::select! {
            biased;
            ()=lease.cancelled()=>Err(ferrum_redis::RedisError::Unknown),
            result=quotas.check(ip,login,deadline.into_std())=>result,
        };
        match result {
            Ok(true) => None,
            Ok(false) => Some(rejection(StatusCode::TOO_MANY_REQUESTS)),
            Err(error) => Some(
                crate::ApiError::new(StatusCode::SERVICE_UNAVAILABLE, error.metadata().code())
                    .into_response(),
            ),
        }
    }

    async fn dispatch(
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
        if let Err(status) = self.check_source(request.uri().path(), client, preflight, &lease) {
            drain_on_reject(request, drain_until(start, deadline), body_pending).await;
            return Ok(dispatch_outcome(rejection(status), cors, https));
        }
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
            drain_on_reject(request, drain_until(start, deadline), body_pending).await;
            return Ok(dispatch_outcome(response, cors, https));
        }
        if let OriginPolicy::Preflight(origin) = origin_policy {
            let response =
                preflight_response(&origin, &lease.data().router, request, allow_credentials).await;
            return Ok(DispatchOutcome {
                name: "http.preflight",
                response,
                https,
                cors: None,
            });
        }
        let response = match QueryParams::parse(request.uri().query()) {
            Ok(query) => self
                .dispatch_route(
                    request,
                    start,
                    body_pending,
                    &mut lease,
                    DispatchContext {
                        deadline,
                        ids,
                        client,
                        query,
                        origin: origin_policy,
                        allow_credentials,
                    },
                )
                .await
                .unwrap_or_else(IntoResponse::into_response),
            Err(status) => status.into_response(),
        };
        Ok(dispatch_outcome(response, cors, https))
    }

    async fn dispatch_route(
        &self,
        mut request: Request<Body>,
        start: Instant,
        body_pending: &mut bool,
        lease: &mut ferrum_runtime::Lease<Routes>,
        ctx: DispatchContext,
    ) -> Result<Response, StatusCode> {
        let routes = lease.data();
        if let Err(status) = self.check_admission(lease, &request) {
            drain_on_reject(request, drain_until(start, ctx.deadline), body_pending).await;
            return Ok(rejection(status));
        }
        let deadline = ctx.deadline;
        let queue_deadline = queue_until(start, deadline);
        let probe_request = is_probe(request.uri().path());
        let mutation = if probe_request {
            None
        } else {
            let mutation = crate::context::Mutation::default();
            request.extensions_mut().insert(Admission {
                mutation: mutation.clone(),
                ids: ctx.ids,
                client: ctx.client,
                query: ctx.query,
                drain_until: drain_until(start, deadline),
                deadline,
                origin: ctx.origin,
                allow_credentials: ctx.allow_credentials,
            });
            Some(mutation)
        };
        let work = execute_service(
            routes.router.clone(),
            Arc::clone(&self.running),
            request,
            queue_deadline,
            deadline,
        );
        let outcome = tokio::select! {
            biased;
            ()=lease.cancelled()=>Err(StatusCode::SERVICE_UNAVAILABLE),
            result=work=>result,
        };
        match (outcome, mutation.as_ref().and_then(|m| m.pending())) {
            (Err(_), Some(code)) => {
                Ok(crate::ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code).into_response())
            }
            (result, _) => result,
        }
    }

    fn check_admission(
        &self,
        lease: &ferrum_runtime::Lease<Routes>,
        request: &Request<Body>,
    ) -> Result<(), StatusCode> {
        let routes = lease.data();
        let path = request.uri().path();
        if !is_probe(path) {
            self.limits.shared(
                &routes.settings,
                lease.generation(),
                false,
                lease.published_at(),
            )?;
        }
        if path.starts_with("/api/") && !routes.health.is_ready() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(())
    }
}

fn is_probe(path: &str) -> bool {
    matches!(path, "/health/startup" | "/health/live" | "/health/ready")
}

fn request_origin(
    request: &Request<Body>,
    peer_ip: IpAddr,
    settings: &ferrum_config::Settings,
) -> Result<(ClientInfo, OriginPolicy), (StatusCode, bool)> {
    let headers = request.headers();
    let client = resolve_client(peer_ip, headers, settings.trusted_proxies());
    let https = client.is_https();
    let (host, port) =
        valid_host(request, settings.allowed_hosts()).ok_or((StatusCode::BAD_REQUEST, https))?;
    let preflight = request.method() == Method::OPTIONS
        && headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    let origin = check_origin(
        headers,
        host,
        port,
        &client,
        settings.allowed_origins(),
        preflight,
    )
    .map_err(|status| (status, https))?;
    Ok((client, origin))
}

fn rejection(status: StatusCode) -> Response {
    let mut response = status.into_response();
    if status == StatusCode::TOO_MANY_REQUESTS {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
    }
    response
}

fn dispatch_outcome(
    mut response: Response,
    cors: Option<CorsResponse>,
    https: bool,
) -> DispatchOutcome {
    if response.status() == StatusCode::TOO_MANY_REQUESTS
        && !response.headers().contains_key(header::RETRY_AFTER)
    {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
    }
    let name = response
        .extensions()
        .get::<RouteName>()
        .map_or("http.rejected", |name| name.0);
    if response
        .extensions()
        .get::<route::BodyLimitRejected>()
        .is_some()
    {
        response.headers_mut().remove(header::ALLOW);
    }
    DispatchOutcome {
        name,
        cors,
        response,
        https,
    }
}

fn content_length(headers: &axum::http::HeaderMap) -> Result<Option<u64>, StatusCode> {
    let Some(value) = headers.get(header::CONTENT_LENGTH) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Some)
        .ok_or(StatusCode::BAD_REQUEST)
}

async fn execute_service(
    router: axum::Router,
    running: Arc<Semaphore>,
    request: Request<Body>,
    queue_deadline: Instant,
    deadline: Instant,
) -> Result<Response, StatusCode> {
    let _permit = timeout_at(queue_deadline, running.acquire_owned())
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if Instant::now() >= queue_deadline {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let work = router.oneshot(request);
    tokio::pin!(work);
    let guarded = std::future::poll_fn(|cx| {
        if Instant::now() >= deadline {
            return std::task::Poll::Ready(None);
        }
        work.as_mut().poll(cx).map(Some)
    });
    match timeout_at(deadline, guarded).await {
        Ok(Some(Ok(response))) if Instant::now() < deadline => Ok(response),
        _ => Err(StatusCode::GATEWAY_TIMEOUT),
    }
}

async fn preflight_response(
    origin: &str,
    router: &axum::Router,
    request: Request<Body>,
    credentials: bool,
) -> Response {
    let Some(method) = preflight_method(request.headers(), credentials) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Ok(routed) = router.clone().oneshot(request).await;
    let Some(allowed) = routed
        .headers()
        .get(header::ALLOW)
        .and_then(|value| value.to_str().ok())
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let methods: Vec<_> = allowed
        .split(',')
        .map(str::trim)
        .filter(|allowed| *allowed != "HEAD" || method == Method::HEAD)
        .collect();
    if !methods.contains(&method.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    if !apply_cors_headers(
        response.headers_mut(),
        origin,
        Some(&methods.join(", ")),
        credentials,
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    response
}

fn preflight_method(headers: &HeaderMap, credentials: bool) -> Option<Method> {
    let mut methods = headers
        .get_all(header::ACCESS_CONTROL_REQUEST_METHOD)
        .iter();
    let method = Method::from_bytes(methods.next()?.as_bytes()).ok()?;
    if methods.next().is_some() {
        return None;
    }
    let mut requested = headers
        .get_all(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .iter();
    if let Some(field) = requested.next() {
        let field = field.to_str().ok()?;
        if requested.next().is_some()
            || field.len() > 512
            || !field
                .split(',')
                .all(|name| allowed_cors_header(name.trim(), credentials))
        {
            return None;
        }
    }
    Some(method)
}

fn allowed_cors_header(name: &str, credentials: bool) -> bool {
    ["content-type", "accept-language", "authorization"]
        .iter()
        .any(|allowed| name.eq_ignore_ascii_case(allowed))
        || (credentials && name.eq_ignore_ascii_case(CSRF_HEADER))
}

fn queue_until(start: Instant, deadline: Instant) -> Instant {
    deadline.min(start + Duration::from_millis(100))
}

fn drain_until(start: Instant, deadline: Instant) -> Instant {
    deadline.min(start + Duration::from_millis(10))
}

async fn drain_on_reject(request: Request<Body>, until: Instant, body_pending: &mut bool) {
    if *body_pending {
        *body_pending = !drain_limited(request, until).await;
    }
}

async fn drain_limited(request: Request<Body>, until: Instant) -> bool {
    const LIMIT: usize = 1024;
    if Instant::now() >= until
        || request.headers().contains_key(header::EXPECT)
        || !matches!(request.body().size_hint().upper(), Some(size) if size <= LIMIT as u64)
    {
        return false;
    }
    matches!(
        timeout_at(until, axum::body::to_bytes(request.into_body(), LIMIT)).await,
        Ok(Ok(_))
    )
}
