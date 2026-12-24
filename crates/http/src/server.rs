use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use ferrum_error::error_code;
use ferrum_observability::{Identifiers, event};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};

use crate::admission::Gate;
use crate::service::{self, Service};
use crate::source::{Input, monitor};
use crate::{Application, ServerError};

#[cfg(test)]
mod tests;

#[derive(Default)]
struct Options {
    port: Option<u16>,
    check: bool,
    schema: bool,
    openapi: bool,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Self, ServerError> {
        let mut args = args.into_iter();
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--check") if !options.check => options.check = true,
                Some("--schema") if !options.schema => options.schema = true,
                Some("--openapi") if !options.openapi => options.openapi = true,
                Some("--port") if options.port.is_none() => {
                    let value = args.next().ok_or(ServerError::Argument)?;
                    let text = value.to_str().ok_or(ServerError::Argument)?;
                    if text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(ServerError::Argument);
                    }
                    options.port = Some(text.parse().map_err(|_| ServerError::Argument)?);
                }
                _ => return Err(ServerError::Argument),
            }
        }
        if (options.schema || options.openapi) && (options.check || options.port.is_some())
            || (options.schema && options.openapi)
        {
            return Err(ServerError::Argument);
        }
        Ok(options)
    }
}

/// 從目前目錄的 `config/default.toml` 組裝本機服務，只在 IPv4 回送位址接聽。
/// 支援 `--port`、`--check`、`--schema` 及選配的 `--openapi`。
/// 檢查指令不會接聽或執行遷移。設定錯誤、必要依賴失效或關閉逾時會回傳錯誤。
///
/// ```
/// async fn serve() -> Result<(), ferrum_http::ServerError> {
///     ferrum_http::run(ferrum_http::Application::default()).await
/// }
/// ```
pub async fn run(application: Application) -> Result<(), ServerError> {
    run_until(application, signal()).await
}

/// 由組裝者提供關閉通知，其餘設定、啟動限制、重載與排空流程均與一般服務相同。
///
/// ```
/// # async fn example()->Result<(),ferrum_http::ServerError>{
/// let app=ferrum_http::Application::default();
/// ferrum_http::run_until(app,async{Ok(())}).await
/// # }
/// ```
pub async fn run_until(
    application: Application,
    shutdown: impl Future<Output = io::Result<()>>,
) -> Result<(), ServerError> {
    let options = Options::parse(std::env::args_os().skip(1))?;
    run_with_options(application, options, None, shutdown).await
}

/// 由作業系統指派 IPv4 回送連接埠，並持續持有同一接聽 socket 直到停止接收請求。
/// 完成啟動後以 `ready` 通知實際連接埠。繫結、設定驗證或通知失敗時回傳錯誤。
/// 採用目前目錄的本機服務設定，要求接聽位址為 `127.0.0.1`，並略過命令列參數。
///
/// ```
/// # async fn example() -> Result<(), ferrum_http::ServerError> {
/// let app = ferrum_http::Application::default();
/// ferrum_http::run_on_ephemeral_port(app, |_| Ok(()), async { Ok(()) }).await
/// # }
/// ```
pub async fn run_on_ephemeral_port(
    application: Application,
    ready: impl FnOnce(NonZeroU16) -> io::Result<()>,
    shutdown: impl Future<Output = io::Result<()>>,
) -> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = NonZeroU16::new(listener.local_addr()?.port()).ok_or(ServerError::State)?;
    let options = Options {
        port: Some(port.get()),
        ..Options::default()
    };
    run_with_options(application, options, Some(listener), async move {
        ready(port)?;
        shutdown.await
    })
    .await
}

async fn run_with_options(
    mut application: Application,
    options: Options,
    listener: Option<TcpListener>,
    shutdown: impl Future<Output = io::Result<()>>,
) -> Result<(), ServerError> {
    if options.schema {
        writeln!(io::stdout().lock(), "{}", ferrum_config::schema())?;
        return Ok(());
    }
    let input = Arc::new(Input::local(options.port)?);
    let settings = timeout(Duration::from_secs(5), input.read())
        .await
        .map_err(|_| ServerError::Unstable)??;
    if let Some(configure) = application.configure.take() {
        application = configure(application, &settings, options.openapi)?;
        if application.configure.is_some() {
            return Err(ServerError::InvalidRoute);
        }
    }
    service::check(&application, &settings)?;
    if options.check || options.openapi {
        let routes = crate::routes::Routes::build(
            settings,
            &application.health,
            &application.endpoints,
            &application.validators,
            application.contract.as_ref(),
            &application.authenticators,
        )?;
        if options.openapi {
            let document = routes.contract.ok_or(ServerError::Argument)?;
            writeln!(io::stdout().lock(), "{document}")?;
            return Ok(());
        }
        for check in application.monitors {
            check.check().await?;
        }
        writeln!(io::stdout().lock(), "設定與模組相依驗證通過")?;
        return Ok(());
    }
    let metrics = application.metrics.take();
    let bind_ip = settings.bind();
    let address = SocketAddr::new(bind_ip, settings.port().get());
    if let Some(listener) = &listener
        && listener.local_addr()? != address
    {
        return Err(ServerError::Argument);
    }
    let mut service = Service::start(application, settings).await?;
    let listener = match listener {
        Some(listener) => listener,
        None => TcpListener::bind(address).await?,
    };
    let metrics_listener = match metrics {
        Some(endpoint) => Some((
            crate::metrics_server::bind(endpoint.bind).await?,
            endpoint.render,
        )),
        None => None,
    };
    event("server.ready", None);
    serve(
        listener,
        bind_ip.is_loopback(),
        &mut service,
        input,
        metrics_listener,
        shutdown,
    )
    .await
}

#[cfg(unix)]
async fn signal() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        signal=tokio::signal::ctrl_c()=>signal,
        _=terminate.recv()=>Ok(()),
    }
}

#[cfg(not(unix))]
async fn signal() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}

async fn serve(
    listener: TcpListener,
    loopback_only: bool,
    service: &mut Service,
    input: Arc<Input>,
    metrics_listener: Option<(TcpListener, crate::integration::MetricsRenderer)>,
    shutdown: impl Future<Output = io::Result<()>>,
) -> Result<(), ServerError> {
    let mut connections = JoinSet::new();
    let gate = Arc::clone(&service.gate);
    let capacity = service.connection_limit;
    let (draining, stop) = watch::channel(());
    let metrics_task = metrics_listener.map(|(metrics, render)| {
        tokio::spawn(crate::metrics_server::serve(
            metrics,
            render,
            stop.clone(),
            service.drain_timeout,
        ))
    });
    let mut maintenance = JoinSet::new();
    if let Some(start) = service.maintenance.take() {
        maintenance.spawn(start(stop.clone()));
    }
    let monitors = service.monitors.clone();
    let observe = watch_monitors(monitors);
    let result = tokio::select! {
        biased;
        result=shutdown=>result.map_err(ServerError::Io),
        result=observe=>result,
        _=maintenance.join_next(),if !maintenance.is_empty()=>Err(ServerError::Dependency),
        result=monitor(service,input)=>result,
        result=accept(&listener,loopback_only,gate,capacity,&mut connections,stop)=>result,
    };
    drop(listener);
    drop(draining);
    event("server.draining", None);
    let deadline = Instant::now() + service.drain_timeout;
    let (cleanup, drained, metrics_drained, maintained) = tokio::join!(
        service.shutdown(),
        drain_connections(&mut connections, deadline),
        drain_metrics(metrics_task),
        timeout_at(deadline, maintenance.join_next()),
    );
    if let Some(outcome) = maintained.map_err(|_| ServerError::Dependency)? {
        outcome.map_err(|_| ServerError::State)??;
    }
    drained?;
    metrics_drained?;
    cleanup?;
    result?;
    event("server.stopped", None);
    Ok(())
}

async fn drain_metrics(
    task: Option<tokio::task::JoinHandle<Result<(), ServerError>>>,
) -> Result<(), ServerError> {
    let Some(handle) = task else {
        return Ok(());
    };
    handle.await.map_err(|_| ServerError::State)?
}

async fn watch_monitors(
    monitors: Vec<Arc<crate::integration::Monitor>>,
) -> Result<(), ServerError> {
    if monitors.is_empty() {
        return std::future::pending().await;
    }
    let mut watchers = JoinSet::new();
    for monitor in monitors {
        watchers.spawn(monitor.watch());
    }
    while let Some(joined) = watchers.join_next().await {
        let outcome = joined.map_err(|_| ServerError::State)?;
        outcome?;
    }
    Ok(())
}

async fn drain_connections(
    connections: &mut JoinSet<()>,
    deadline: Instant,
) -> Result<(), ServerError> {
    match timeout_at(deadline, join_all(connections)).await {
        Ok(result) => result?,
        Err(_) => {
            connections.abort_all();
            return Err(ServerError::Shutdown);
        }
    }
    Ok(())
}

async fn join_all(tasks: &mut JoinSet<()>) -> Result<(), ServerError> {
    while let Some(joined) = tasks.join_next().await {
        joined.map_err(|_| ServerError::State)?;
    }
    Ok(())
}

async fn accept(
    listener: &TcpListener,
    loopback_only: bool,
    gate: Arc<Gate>,
    capacity: usize,
    tasks: &mut JoinSet<()>,
    mut stop: watch::Receiver<()>,
) -> Result<(), ServerError> {
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return Ok(()),
            Some(result)=tasks.join_next(), if !tasks.is_empty()=>{result.map_err(|_|ServerError::State)?;}
            result=listener.accept(), if tasks.len()<capacity=>{
                match result {
                    Ok((stream, peer)) => {
                        if !loopback_only || peer.ip().is_loopback() {
                            tasks.spawn(connection(stream, peer.ip(), Arc::clone(&gate), stop.clone()));
                        }
                    }
                    Err(_) => {
                        event("http.accept_failed", Some(error_code!("http.transport")));
                        if accept_backoff(&mut stop).await {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}

async fn accept_backoff(stop: &mut watch::Receiver<()>) -> bool {
    tokio::select! {
        biased;
        _ = stop.changed() => true,
        _ = tokio::time::sleep(Duration::from_millis(50)) => false,
    }
}

async fn connection(
    stream: TcpStream,
    peer_ip: IpAddr,
    gate: Arc<Gate>,
    stop: watch::Receiver<()>,
) {
    if stream.set_nodelay(true).is_err() {
        event("http.transport_failed", Some(error_code!("http.transport")));
        return;
    }
    transport(stream, peer_ip, gate, stop).await;
}

async fn transport(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    peer_ip: IpAddr,
    gate: Arc<Gate>,
    mut stop: watch::Receiver<()>,
) {
    let handler = service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
        let gate = Arc::clone(&gate);
        async move {
            let ids = Identifiers::issue()?;
            let response = gate.respond(request.map(Body::new), ids, peer_ip).await;
            Ok::<_, ferrum_observability::IdError>(response)
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(true)
        .half_close(true)
        .max_headers(64)
        .max_header_size(16 * 1024)
        .max_buf_size(16 * 1024)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(5));
    let work = async {
        let mut connection =
            std::pin::pin!(builder.serve_connection(TokioIo::new(&mut stream), handler));
        tokio::select! {
            biased;
            _=stop.changed()=>{
                connection.as_mut().graceful_shutdown();
                connection.await
            }
            result=&mut connection=>result,
        }
    };
    let result = timeout(Duration::from_secs(310), work).await;
    if !matches!(result, Ok(Ok(()))) {
        event("http.transport_failed", Some(error_code!("http.transport")));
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
