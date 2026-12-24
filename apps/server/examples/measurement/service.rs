use ferrum_http::{Application, RequestEvent};
use ferrum_metrics::{Prometheus, Registry};
use serde_json::json;
use std::io::{self, Read, Write};
use std::num::NonZeroU16;
use std::sync::Arc;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::{Layer, layer::SubscriberExt};

use super::{Result, example};

#[tokio::main(worker_threads = 2)]
pub(super) async fn start(mode: &str) -> Result {
    let logs = match mode {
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
    };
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
    ferrum_http::run_on_ephemeral_port(app, announce_ready, stop()).await?;
    let dropped = logs.as_ref().map(|guard| guard.dropped());
    if let Some(logs) = logs {
        logs.flush()?;
    }
    let text = report
        .as_ref()
        .map(|metrics| metrics.render())
        .unwrap_or_default();
    let count = text.lines().find_map(|line| {
        line.strip_prefix("ferrum_http_request_duration_seconds_count ")
            .and_then(|n| n.parse::<u64>().ok())
    });
    let summary = json!({"dropped":dropped,"samples":count,"metrics_bytes":text.len()});
    writeln!(io::stdout().lock(), "{summary}")?;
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

fn announce_ready(port: NonZeroU16) -> io::Result<()> {
    let [high, low] = port.get().to_be_bytes();
    let mut output = io::stdout().lock();
    output.write_all(&[b'R', high, low])?;
    output.flush()
}

async fn stop() -> io::Result<()> {
    tokio::task::spawn_blocking(|| io::stdin().lock().read_exact(&mut [0u8; 1]))
        .await
        .map_err(io::Error::other)?
}
