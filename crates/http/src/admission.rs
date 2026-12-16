use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use ferrum_observability::Identifiers;
use ferrum_runtime::Reader;
use hyper::body::Body as _;
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};
use tower::{ServiceExt, limit::ConcurrencyLimit, timeout::Timeout};

use crate::ClientInfo;
use crate::context::QueryParams;
use crate::endpoint::{BodyConsumed, MAX_REQUEST_LIMIT};
use crate::integration::{Observer, Timing};
use crate::policy::{OriginPolicy, apply_cors_headers, check_origin, resolve_client, valid_host};
use crate::problem::{Language, finalize};
use crate::routes::Routes;

pub(crate) mod route;

use route::{Admission, RouteName};

#[cfg(test)]
mod tests;

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn take(&mut self, now: Instant, per_sec: u32, burst: u32) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let max_burst = f64::from(burst);
        let clamped = self.tokens.min(max_burst);
        self.tokens = (clamped + elapsed * f64::from(per_sec)).min(max_burst);
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

struct DispatchContext {
    ids: Identifiers,
    client: ClientInfo,
    query: QueryParams,
    cors_origin: Option<String>,
}

struct DispatchOutcome {
    name: &'static str,
    response: Response,
    https: bool,
    cors_origin: Option<String>,
}

pub(crate) struct Gate {
    reader: Reader<Routes>,
    namespace: &'static str,
    waiting: Semaphore,
    running: Arc<Semaphore>,
    rate: Mutex<Bucket>,
    observer: Option<Observer>,
}

impl Gate {
    pub(crate) fn new(
        reader: Reader<Routes>,
        capacity: usize,
        burst: u32,
        namespace: &'static str,
        observer: Option<Observer>,
    ) -> Self {
        Self {
            reader,
            namespace,
            observer,
            waiting: Semaphore::new(capacity + 32),
            running: Arc::new(Semaphore::new(capacity)),
            rate: Mutex::new(Bucket {
                tokens: f64::from(burst),
                last: Instant::now(),
            }),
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
        let language = Language::preferred(request.headers());
        let mut body_pending = !request.body().is_end_stream();
        let (outcome, https, cors_origin) = match self
            .dispatch(request, ids, start, peer_ip, &mut body_pending)
            .await
        {
            Ok(out) => ((out.name, out.response), out.https, out.cors_origin),
            Err((status, https)) => (("http.rejected", status.into_response()), https, None),
        };
        let (name, response) = outcome;
        let close = body_pending && response.extensions().get::<BodyConsumed>().is_none();
        let mut response = finalize(response, ids, language, self.namespace, https);
        if let Some(origin) = cors_origin {
            let _ = apply_cors_headers(response.headers_mut(), &origin, None);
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

    fn take_rate(&self, per_sec: u32, burst: u32) -> Result<(), StatusCode> {
        if !self
            .rate
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .take(Instant::now(), per_sec, burst)
        {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        Ok(())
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
        let (client, origin_policy) = {
            let routes = lease.data();
            let client = resolve_client(
                peer_ip,
                request.headers(),
                routes.settings.trusted_proxies(),
            );
            let https = client.is_https();
            let host = valid_host(&request, routes.settings.allowed_hosts())
                .ok_or((StatusCode::BAD_REQUEST, https))?;
            let is_options = request.method() == Method::OPTIONS;
            let policy = check_origin(
                request.headers(),
                &host,
                &client,
                routes.settings.allowed_origins(),
                is_options,
            )
            .map_err(|status| (status, https))?;
            (client, policy)
        };
        let https = client.is_https();
        let query = QueryParams::parse(request.uri().query()).map_err(|status| (status, https))?;
        let cors_origin = match &origin_policy {
            OriginPolicy::AllowCors(origin) => Some(origin.clone()),
            _ => None,
        };
        if let OriginPolicy::Preflight(origin) = origin_policy {
            let response = preflight_response(&origin, &lease.data().router, request).await;
            return Ok(DispatchOutcome {
                name: "http.preflight",
                response,
                https,
                cors_origin: None,
            });
        }
        self.dispatch_route(
            request,
            start,
            body_pending,
            &mut lease,
            DispatchContext {
                ids,
                client,
                query,
                cors_origin,
            },
        )
        .await
    }

    async fn dispatch_route(
        &self,
        mut request: Request<Body>,
        start: Instant,
        body_pending: &mut bool,
        lease: &mut ferrum_runtime::Lease<Routes>,
        ctx: DispatchContext,
    ) -> Result<DispatchOutcome, (StatusCode, bool)> {
        let https = ctx.client.is_https();
        let routes = lease.data();
        if let Err(status) = self.check_admission(routes, &request) {
            drain_on_reject(request, start, body_pending).await;
            return Err((status, https));
        }
        let deadline = start + routes.settings.request_timeout();
        request.extensions_mut().insert(Admission {
            ids: ctx.ids,
            client: ctx.client,
            query: ctx.query,
            start,
            deadline,
        });
        let queue_deadline = deadline.min(start + Duration::from_millis(100));
        let service =
            ConcurrencyLimit::with_semaphore(routes.router.clone(), Arc::clone(&self.running));
        let work = execute_service(service, request, queue_deadline, deadline);
        tokio::select! {
            biased;
            ()=lease.cancelled()=>Err((StatusCode::SERVICE_UNAVAILABLE, https)),
            result=work=>result
                .map(|response| dispatch_outcome(response, ctx.cors_origin, https))
                .map_err(|status| (status, https)),
        }
    }

    fn check_admission(&self, routes: &Routes, request: &Request<Body>) -> Result<(), StatusCode> {
        let path = request.uri().path();
        let is_probe = matches!(path, "/health/startup" | "/health/live" | "/health/ready");
        if !is_probe {
            self.take_rate(
                routes.settings.rate_limit_per_sec(),
                routes.settings.rate_limit_burst(),
            )?;
        }
        if path.starts_with("/api/")
            && !routes
                .health
                .read()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                .snapshot(std::time::Instant::now())
                .ready()
        {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(())
    }
}

fn dispatch_outcome(
    mut response: Response,
    cors_origin: Option<String>,
    https: bool,
) -> DispatchOutcome {
    let name = response
        .extensions()
        .get::<RouteName>()
        .map_or("http.rejected", |name| name.0);
    let cors_origin = if response
        .extensions()
        .get::<route::BodyLimitRejected>()
        .is_some()
    {
        response.headers_mut().remove(header::ALLOW);
        None
    } else {
        cors_origin
    };
    DispatchOutcome {
        name,
        cors_origin,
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
    service: ConcurrencyLimit<axum::Router>,
    request: Request<Body>,
    queue_deadline: Instant,
    deadline: Instant,
) -> Result<Response, StatusCode> {
    let Ok(ready) = timeout_at(
        queue_deadline,
        ServiceExt::<Request<Body>>::ready_oneshot(service),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let now = Instant::now();
    if now >= queue_deadline {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Timeout::new(ready, deadline - now)
        .oneshot(request)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)
}

async fn preflight_response(
    origin: &str,
    router: &axum::Router,
    request: Request<Body>,
) -> Response {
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
        .filter(|method| *method != "HEAD")
        .collect();
    let mut response = StatusCode::NO_CONTENT.into_response();
    if !apply_cors_headers(response.headers_mut(), origin, Some(&methods.join(", "))) {
        return StatusCode::FORBIDDEN.into_response();
    }
    response
}

async fn drain_on_reject(request: Request<Body>, start: Instant, body_pending: &mut bool) {
    if *body_pending {
        *body_pending = !drain_limited(request, start).await;
    }
}

async fn drain_limited(request: Request<Body>, start: Instant) -> bool {
    const LIMIT: usize = 1024;
    if request.headers().contains_key(header::EXPECT)
        || !matches!(request.body().size_hint().upper(), Some(size) if size <= LIMIT as u64)
    {
        return false;
    }
    matches!(
        timeout_at(
            start + Duration::from_millis(10),
            axum::body::to_bytes(request.into_body(), LIMIT),
        )
        .await,
        Ok(Ok(_))
    )
}
