use super::*;
use ferrum_config::Settings;
use ferrum_kernel::{ModuleDescriptor, ModuleId, Version};
use hyper::server::conn::http2;
use std::collections::BTreeMap;
use std::sync::{Mutex, Weak};

mod frames;
mod outbound;
#[cfg(test)]
mod tests;

const STREAMS: u32 = 8;

pub(crate) fn enabled(settings: &Settings) -> bool {
    settings.enabled().any(|id| id.as_str() == "http2")
}

pub(crate) fn requires_restart(previous: &Settings, next: &Settings) -> bool {
    previous
        .changes(next)
        .modules
        .iter()
        .any(|id| id.as_str() == "http2")
        || (enabled(previous) && previous.trusted_proxies() != next.trusted_proxies())
}

pub(super) fn attach(
    mut app: Application,
    settings: &Settings,
) -> Result<Application, ServerError> {
    if !enabled(settings) || app.endpoints.keys().any(|id| id.as_str() == "http2") {
        return Ok(app);
    }
    let module = ModuleDescriptor::new(
        "http2".parse()?,
        "HTTP/2",
        Version::new(1, 0, 0),
        "受控內網代理傳輸",
    )?;
    if settings.module_raw(module.id()).is_some() {
        return Err(ServerError::Argument);
    }
    app.http2 = true;
    app.register(module, [])
}

fn internal(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    }
}

pub(crate) fn check(
    settings: &Settings,
    endpoints: &BTreeMap<ModuleId, Vec<crate::Endpoint>>,
) -> Result<(), ServerError> {
    if !ferrum_config::IpNet::restricted_proxies(settings.trusted_proxies())
        || !(internal(settings.bind()) || settings.bind().is_unspecified())
        || settings.max_request_bytes() > 16384
        || settings.max_response_bytes() > 65536
        || settings
            .enabled()
            .filter_map(|id| endpoints.get(id))
            .flatten()
            .any(|endpoint| {
                endpoint.max_request_bytes().is_some_and(|v| v > 16384)
                    || endpoint.max_response_bytes().is_some_and(|v| v > 65536)
            })
    {
        return Err(ServerError::Argument);
    }
    Ok(())
}

#[derive(Clone)]
struct Executor(Weak<Mutex<JoinSet<()>>>);

impl<F> hyper::rt::Executor<F> for Executor
where
    F: Future<Output = ()> + Send + 'static,
{
    fn execute(&self, work: F) {
        let Some(owner) = self.0.upgrade() else {
            event("http.stream_refused", Some(error_code!("http.transport")));
            return;
        };
        let Ok(mut tasks) = owner.lock() else {
            event("http.stream_failed", Some(error_code!("http.transport")));
            return;
        };
        while let Some(done) = tasks.try_join_next() {
            if done.is_err() {
                event("http.stream_failed", Some(error_code!("http.transport")));
            }
        }
        if tasks.len() < STREAMS as usize {
            tasks.spawn(outbound::drive(work));
        } else {
            event("http.stream_refused", Some(error_code!("http.capacity")));
        }
    }
}

async fn reap(tasks: &Mutex<JoinSet<()>>) {
    use std::task::Poll;
    loop {
        let completed = std::future::poll_fn(|cx| {
            let Ok(mut active) = tasks.lock() else {
                return Poll::Ready(false);
            };
            match active.poll_join_next(cx) {
                Poll::Ready(Some(done)) => Poll::Ready(done.is_ok()),
                Poll::Ready(None) | Poll::Pending => Poll::Pending,
            }
        })
        .await;
        if !completed {
            event("http.stream_failed", Some(error_code!("http.transport")));
            return;
        }
    }
}

async fn close(tasks: &Mutex<JoinSet<()>>) {
    let mut pending = match tasks.lock() {
        Ok(mut owned) => std::mem::take(&mut *owned),
        Err(_) => {
            event("http.stream_failed", Some(error_code!("http.transport")));
            return;
        }
    };
    pending.abort_all();
    while let Some(done) = pending.join_next().await {
        if let Err(error) = done
            && !error.is_cancelled()
        {
            event("http.stream_failed", Some(error_code!("http.transport")));
        }
    }
}

fn builder(tasks: &Arc<Mutex<JoinSet<()>>>) -> http2::Builder<Executor> {
    let mut builder = http2::Builder::new(Executor(Arc::downgrade(tasks)));
    builder
        .timer(TokioTimer::new())
        .adaptive_window(false)
        .initial_stream_window_size(16384)
        .initial_connection_window_size(65535)
        .max_concurrent_streams(STREAMS)
        .max_header_list_size(16384)
        .header_table_size(4096)
        .max_frame_size(16384)
        .max_send_buf_size(16384)
        .max_pending_accept_reset_streams(16)
        .max_local_error_reset_streams(16)
        .keep_alive_interval(Duration::from_secs(15))
        .keep_alive_timeout(Duration::from_secs(5));
    builder
}

pub(super) async fn serve(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    peer: IpAddr,
    gate: Arc<Gate>,
    mut stop: watch::Receiver<()>,
) {
    if !internal(peer) {
        return;
    }
    let tasks = Arc::new(Mutex::new(JoinSet::new()));
    let handler = service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
        let gate = gate.clone();
        async move {
            let ids = Identifiers::issue().map_err(|_| io::ErrorKind::Other)?;
            let mut response = gate.respond(request.map(Body::new), ids, peer).await;
            response
                .headers_mut()
                .remove(axum::http::header::CONNECTION);
            outbound::Outbound::response(response)
        }
    });
    let io = TokioIo::new(frames::Limited::new(stream));
    let mut connection = std::pin::pin!(builder(&tasks).serve_connection(io, handler));
    let lifetime = Instant::now() + Duration::from_secs(300);
    let mut draining = false;
    let expiry = tokio::time::sleep_until(lifetime);
    tokio::pin!(expiry);
    let reaper = reap(&tasks);
    tokio::pin!(reaper);
    loop {
        tokio::select! {
            biased;
            _=stop.changed(), if !draining=>{},
            ()=&mut expiry=>{
                if draining {
                    event("http.transport_failed",Some(error_code!("http.timeout")));
                    break;
                }
            }
            done=&mut connection=>{
                if done.is_err() {
                    event("http.transport_failed",Some(error_code!("http.transport")));
                }
                break;
            }
            ()=&mut reaper=>break,
        }
        connection.as_mut().graceful_shutdown();
        draining = true;
        expiry.as_mut().reset(lifetime + Duration::from_secs(10));
    }
    close(&tasks).await;
}
