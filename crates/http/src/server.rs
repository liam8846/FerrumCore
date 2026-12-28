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

mod bootstrap;
#[cfg(feature = "http2")]
pub(crate) mod h2;
mod plan;
pub use bootstrap::{bootstrap, bootstrap_with_plan};
pub use plan::ServerPlan;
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
    let mut plan = ServerPlan::new((Instant::now() + Duration::from_secs(300)).into_std());
    plan.prepare().await?;
    plan.run_until(application, shutdown).await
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
    let parent = Instant::now() + Duration::from_secs(300);
    let mut plan = ServerPlan::new(parent.into_std());
    let listener = timeout_at(parent, TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
        .await
        .map_err(|_| ServerError::Dependency)??;
    let port = NonZeroU16::new(listener.local_addr()?.port()).ok_or(ServerError::State)?;
    let options = Options {
        port: Some(port.get()),
        ..Options::default()
    };
    plan.load(options).await?;
    plan.execute(application, Some(listener), async move {
        ready(port)?;
        shutdown.await
    })
    .await
}

async fn inspect(
    application: Application,
    settings: ferrum_config::Settings,
    document: bool,
    end: Instant,
) -> Result<(), ServerError> {
    let routes = crate::routes::Routes::build(
        settings,
        &application.health,
        &application.endpoints,
        &application.validators,
        &application.typed_loaders,
        application.contract.as_ref(),
        &application.authenticators,
    )?;
    if document {
        let document = routes.contract.ok_or(ServerError::Argument)?;
        return output(document, end).await;
    }
    for check in application.monitors {
        check.check_until(end).await?;
    }
    output("設定與模組相依驗證通過".to_owned(), end).await
}

async fn assemble(
    mut application: Application,
    settings: &ferrum_config::Settings,
    options: &Options,
    end: Instant,
) -> Result<Application, ServerError> {
    let configurers = std::mem::take(&mut application.configurers);
    for configure in configurers {
        application = configure(application, settings, options.openapi)?;
        if !application.configurers.is_empty() {
            return Err(ServerError::invalid_route(
                crate::RouteDiagnostic::new(crate::RouteIssue::NestedConfigure)
                    .with_field("configure"),
            ));
        }
    }
    #[cfg(feature = "redis")]
    {
        application =
            crate::redis_support::attach(application, settings, options.openapi, end.into_std())
                .await?;
    }
    #[cfg(feature = "http2")]
    {
        application = h2::attach(application, settings)?;
    }
    service::check(&application, settings)?;
    #[cfg(feature = "jwt")]
    if options.check && crate::jwt::registered(&application.endpoints) {
        application.authenticators =
            crate::jwt::prepare(application.authenticators, settings, end.into_std()).await?;
    }
    if Instant::now() >= end {
        return Err(ServerError::Dependency);
    }
    Ok(application)
}

async fn output(text: String, end: Instant) -> Result<(), ServerError> {
    let jobs = ferrum_runtime::Blocking::new(1)?;
    jobs.run(end.into_std(), move || {
        writeln!(io::stdout().lock(), "{text}")
    })
    .await??;
    jobs.drain(end.into_std()).await?;
    Ok(())
}

async fn run_with_options(
    application: Application,
    prepared: plan::Prepared,
    listener: Option<TcpListener>,
    shutdown: impl Future<Output = io::Result<()>>,
    stop: &mut Option<Instant>,
) -> Result<(), ServerError> {
    let plan::Prepared {
        options,
        source,
        end,
    } = prepared;
    if options.schema {
        return output(ferrum_config::schema().to_string(), end).await;
    }
    let (input, settings) = source.ok_or(ServerError::State)?;
    let mut application = assemble(application, &settings, &options, end).await?;
    if options.check || options.openapi {
        return inspect(application, settings, options.openapi, end).await;
    }
    let metrics = application.metrics.take();
    let bind_ip = settings.bind();
    let address = SocketAddr::new(bind_ip, settings.port().get());
    if let Some(listener) = &listener
        && listener.local_addr()? != address
    {
        return Err(ServerError::Argument);
    }
    let mut service = Service::start_until(application, settings, end).await?;
    let listener = match listener {
        Some(listener) => listener,
        None => timeout_at(end, TcpListener::bind(address))
            .await
            .map_err(|_| ServerError::Dependency)??,
    };
    let metrics_listener = match metrics {
        Some(endpoint) => Some((
            timeout_at(end, crate::metrics_server::bind(endpoint.bind))
                .await
                .map_err(|_| ServerError::Dependency)??,
            endpoint.render,
        )),
        None => None,
    };
    if Instant::now() >= end {
        return Err(ServerError::Dependency);
    }
    event("server.ready", None);
    let result = serve(
        listener,
        bind_ip.is_loopback(),
        &mut service,
        input,
        metrics_listener,
        shutdown,
    )
    .await;
    *stop = Some(service.begin_shutdown());
    result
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
    let (stop_metrics, stopping) = watch::channel(None);
    let mut metrics = JoinSet::new();
    if let Some((listener, render)) = metrics_listener {
        metrics.spawn(crate::metrics_server::serve(listener, render, stopping));
    }
    let mut maintenance = JoinSet::new();
    for start in std::mem::take(&mut service.maintenance) {
        maintenance.spawn(start(stop.clone()));
    }
    let monitors = service.monitors.clone();
    let observe = watch_monitors(monitors);
    let result = tokio::select! {
        biased;
        result=shutdown=>result.map_err(ServerError::Io),
        result=observe=>result,
        _=metrics.join_next(),if !metrics.is_empty()=>Err(ServerError::Dependency),
        _=maintenance.join_next(),if !maintenance.is_empty()=>Err(ServerError::Dependency),
        result=monitor(service,Arc::clone(&input))=>result,
        result=accept(&listener,loopback_only,gate,capacity,&mut connections,stop)=>result,
    };
    drop(listener);
    let deadline = service.begin_shutdown();
    stop_metrics.send_replace(Some(deadline));
    drop(draining);
    event("server.draining", None);
    let (cleanup, drained, metrics_drained, maintained, sources) = tokio::join!(
        service.shutdown(),
        drain_connections(&mut connections, deadline),
        drain_metrics(&mut metrics, deadline),
        drain_maintenance(&mut maintenance, deadline),
        input.jobs.drain(deadline.into_std()),
    );
    #[cfg(feature = "redis")]
    if let Some(redis) = &service.redis {
        redis
            .close(deadline.into_std())
            .await
            .map_err(|_| ServerError::Dependency)?;
    }
    maintained?;
    sources?;
    drained?;
    metrics_drained?;
    cleanup?;
    result?;
    if Instant::now() >= deadline {
        return Err(ServerError::Shutdown);
    }
    event("server.stopped", None);
    Ok(())
}

async fn drain_maintenance(
    tasks: &mut JoinSet<Result<(), ServerError>>,
    deadline: Instant,
) -> Result<(), ServerError> {
    match timeout_at(deadline, join_maintenance(tasks)).await {
        Ok(result) if Instant::now() < deadline => result,
        _ => {
            tasks.abort_all();
            Err(ServerError::Shutdown)
        }
    }
}

async fn join_maintenance(tasks: &mut JoinSet<Result<(), ServerError>>) -> Result<(), ServerError> {
    let mut failure = None;
    while let Some(joined) = tasks.join_next().await {
        let outcome = match joined {
            Ok(result) => result,
            Err(_) => Err(ServerError::State),
        };
        if let Err(error) = outcome
            && failure.is_none()
        {
            failure = Some(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

async fn drain_metrics(
    tasks: &mut JoinSet<Result<(), ServerError>>,
    end: Instant,
) -> Result<(), ServerError> {
    match timeout_at(end, tasks.join_next()).await {
        Ok(Some(joined)) if Instant::now() < end => joined.map_err(|_| ServerError::State)?,
        Ok(None) if Instant::now() < end => Ok(()),
        _ => {
            tasks.abort_all();
            Err(ServerError::Shutdown)
        }
    }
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
        Ok(result) if Instant::now() < deadline => result?,
        _ => {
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
    #[cfg(feature = "http2")]
    if gate.http2 {
        if gate.accepts_peer(peer_ip) {
            h2::serve(stream, peer_ip, gate, stop).await;
        }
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
