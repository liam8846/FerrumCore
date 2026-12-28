use ferrum_http::{Application, RequestEvent};
use ferrum_metrics::{Prometheus, Registry};
use serde_json::json;
use std::cell::Cell;
use std::io::{self, Read, Write};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::{Layer, layer::SubscriberExt};

use super::{Result, example};

#[cfg(test)]
mod tests;

pub(super) fn start(mode: &str) -> Result {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .max_blocking_threads(8)
        .build()?;
    let result = runtime.block_on(serve(mode));
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

fn logging(mode: &str) -> Result<Option<ferrum_observability::LogGuard>> {
    Ok(match mode {
        "baseline" => None,
        "minimal" => {
            let sink = tracing_subscriber::fmt::layer()
                .json()
                .with_writer(io::stderr)
                .with_filter(filter_fn(|metadata| {
                    metadata.target() == "ferrumcore::events"
                        && metadata
                            .fields()
                            .iter()
                            .all(|field| matches!(field.name(), "event" | "error_code"))
                }));
            let subscriber = tracing_subscriber::registry().with(sink);
            tracing_subscriber::util::SubscriberInitExt::try_init(subscriber)?;
            None
        }
        "standard" | "diagnostic" => Some(ferrum_observability::install()?),
        _ => return Err("量測模式無效".into()),
    })
}

async fn serve(mode: &str) -> Result {
    let logs = logging(mode)?;
    let mut catalog = ferrum_openapi::Catalog::default();
    let app = example::register(
        Application::default(),
        example::Store::default(),
        &mut catalog,
    )?;
    let mut app = catalog.attach(app)?;
    let mut report = None;
    if logs.is_some() {
        let metrics = Arc::new(Prometheus::http(&mut Registry::new(25)?)?);
        let observer = Arc::clone(&metrics);
        let detailed = mode == "diagnostic";
        app = app.observe(move |event| observe(event, &observer, detailed))?;
        report = Some(metrics);
    }
    let ready = Cell::new(None);
    let mut deadline = None;
    let shutdown = async {
        let port = ready.take().ok_or(io::ErrorKind::NotConnected)?;
        let end = Instant::now() + Duration::from_secs(900);
        let result = bounded_io(end, move || {
            announce_ready(io::stdout().lock(), port)?;
            receive_stop(io::stdin().lock())
        })
        .await;
        deadline = Some(Instant::now() + Duration::from_secs(14));
        result
    };
    let serving = ferrum_http::run_on_ephemeral_port(
        app,
        |port| {
            ready.set(Some(port));
            Ok(())
        },
        shutdown,
    )
    .await;
    let end = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(1));
    let dropped = logs.as_ref().map(|guard| guard.dropped());
    if let Some(logs) = logs {
        let cap = Instant::now() + Duration::from_secs(1);
        let end = end.min(cap);
        bounded_io(end, move || {
            logs.flush_with_timeout(end.saturating_duration_since(Instant::now()))
                .map_err(io::Error::other)
        })
        .await?;
    }
    serving?;
    let text = report
        .as_ref()
        .map(|metrics| metrics.render())
        .unwrap_or_default();
    let count = text.lines().find_map(|line| {
        line.strip_prefix("ferrum_http_request_duration_seconds_count ")
            .and_then(|n| n.parse::<u64>().ok())
    });
    let summary = json!({"dropped":dropped,"samples":count,"metrics_bytes":text.len()});
    bounded_io(end, move || writeln!(io::stdout().lock(), "{summary}")).await?;
    Ok(())
}

fn observe(event: RequestEvent, metrics: &Prometheus, detailed: bool) {
    match event {
        RequestEvent::Started => {
            metrics.started();
            if detailed {
                ferrum_observability::event("benchmark.received", None);
            }
        }
        RequestEvent::Finished { status, elapsed } => {
            metrics.finished(status, elapsed);
            if detailed {
                ferrum_observability::event("benchmark.completed", None);
            }
        }
    }
}

fn announce_ready(mut output: impl Write, port: NonZeroU16) -> io::Result<()> {
    let [high, low] = port.get().to_be_bytes();
    output.write_all(&[b'R', high, low])?;
    output.flush()
}

fn receive_stop(mut input: impl Read) -> io::Result<()> {
    let mut signal = [0u8; 1];
    input.read_exact(&mut signal)?;
    if signal != [1] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

async fn bounded_io(
    end: Instant,
    task: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    if Instant::now() >= end {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let mut jobs = tokio::task::JoinSet::new();
    jobs.spawn_blocking(move || {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        task()
    });
    tokio::time::timeout_at(end.into(), jobs.join_next())
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
        .ok_or(io::ErrorKind::BrokenPipe)?
        .map_err(io::Error::other)??;
    if Instant::now() >= end {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}
