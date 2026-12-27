use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};

use crate::ServerError;
use crate::integration::MetricsRenderer;

#[cfg(test)]
mod tests;

const MAX_METRICS_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 8;

pub(crate) async fn bind(address: SocketAddr) -> Result<TcpListener, ServerError> {
    TcpListener::bind(address).await.map_err(ServerError::Io)
}

pub(crate) async fn serve(
    listener: TcpListener,
    render: MetricsRenderer,
    mut stop: watch::Receiver<Option<Instant>>,
) -> Result<(), ServerError> {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => break,
            Some(joined) = tasks.join_next(), if !tasks.is_empty() => {
                joined.map_err(|_| ServerError::State)?;
            }
            accepted = listener.accept(), if tasks.len() < MAX_CONNECTIONS => {
                match accepted {
                    Ok((stream, _)) => {
                        tasks.spawn(handle_connection(stream, Arc::clone(&render), stop.clone()));
                    }
                    Err(_) if accept_backoff(&mut stop).await => break,
                    Err(_) => {}
                }
            }
        }
    }
    drop(listener);
    let deadline = (*stop.borrow()).ok_or(ServerError::Shutdown)?;
    drain(&mut tasks, deadline).await
}

async fn accept_backoff(stop: &mut watch::Receiver<Option<Instant>>) -> bool {
    tokio::select! {
        biased;
        _ = stop.changed() => true,
        _ = tokio::time::sleep(Duration::from_millis(50)) => false,
    }
}

async fn drain(tasks: &mut JoinSet<()>, deadline: Instant) -> Result<(), ServerError> {
    match timeout_at(deadline, async {
        while let Some(joined) = tasks.join_next().await {
            joined.map_err(|_| ServerError::State)?;
        }
        Ok::<(), ServerError>(())
    })
    .await
    {
        Ok(result) if Instant::now() < deadline => result,
        _ => {
            tasks.abort_all();
            Err(ServerError::Shutdown)
        }
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    render: MetricsRenderer,
    mut stop: watch::Receiver<Option<Instant>>,
) {
    if stream.set_nodelay(true).is_err() {
        return;
    }
    let handler = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
        let render = Arc::clone(&render);
        async move { Ok::<_, Infallible>(respond(&req, &render)) }
    });
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(true)
        .half_close(true)
        .max_headers(32)
        .max_header_size(8 * 1024)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(2));
    let work = async {
        let mut conn = std::pin::pin!(builder.serve_connection(TokioIo::new(&mut stream), handler));
        tokio::select! {
            biased;
            _ = stop.changed() => {
                conn.as_mut().graceful_shutdown();
                conn.await
            }
            res = &mut conn => res,
        }
    };
    if !matches!(timeout(Duration::from_secs(15), work).await, Ok(Ok(()))) {
        return;
    }
    let mut tail = stream.take(16 * 1024);
    let mut sink = tokio::io::sink();
    let _ = timeout(
        Duration::from_millis(250),
        tokio::io::copy(&mut tail, &mut sink),
    )
    .await;
}

fn respond(req: &hyper::Request<hyper::body::Incoming>, render: &MetricsRenderer) -> Response {
    if req.uri().path() != "/metrics" {
        return empty_with_headers(StatusCode::NOT_FOUND, None);
    }
    if req.method() != Method::GET {
        return empty_with_headers(StatusCode::METHOD_NOT_ALLOWED, Some("GET"));
    }
    let payload = render();
    if payload.len() > MAX_METRICS_BYTES {
        return empty_with_headers(StatusCode::INTERNAL_SERVER_ERROR, None);
    }
    let mut response = (StatusCode::OK, Body::from(payload)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    apply_security_headers(headers);
    response
}

fn empty_with_headers(status: StatusCode, allow: Option<&'static str>) -> Response {
    let mut response = status.into_response();
    let headers = response.headers_mut();
    if let Some(method) = allow {
        headers.insert(header::ALLOW, HeaderValue::from_static(method));
    }
    apply_security_headers(headers);
    response
}

fn apply_security_headers(headers: &mut axum::http::HeaderMap) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}
