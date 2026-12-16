use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::Arc;

use ferrum_http::{Application, RequestEvent, ServerError};
use ferrum_metrics::{Prometheus, Registry};

use super::MetricsKind;

fn resolve_metrics_bind() -> Result<SocketAddr, ServerError> {
    let raw = match std::env::var_os("FERRUM_METRICS_BIND") {
        Some(value) => value.into_string().map_err(|_| ServerError::Argument)?,
        None => "127.0.0.1:9090".to_owned(),
    };
    let bind: SocketAddr = raw.parse().map_err(|_| ServerError::Argument)?;
    if bind.port() == 0 || bind.ip().is_unspecified() {
        return Err(ServerError::Argument);
    }
    Ok(bind)
}

pub(super) fn install(
    application: Application,
    kind: MetricsKind,
) -> Result<(Application, Option<Arc<Prometheus>>), ServerError> {
    if kind == MetricsKind::Off {
        return Ok((application, None));
    }
    let bind = if kind == MetricsKind::Http {
        Some(resolve_metrics_bind()?)
    } else {
        None
    };
    let mut registry = Registry::new(25).map_err(|_| ServerError::State)?;
    let report = Arc::new(Prometheus::http(&mut registry).map_err(|_| ServerError::State)?);
    let observer = Arc::clone(&report);
    let application = application.observe(move |event| match event {
        RequestEvent::Started => observer.started(),
        RequestEvent::Finished { status, elapsed } => observer.finished(status, elapsed),
    })?;
    if let Some(bind) = bind {
        let renderer = Arc::clone(&report);
        let application = application.metrics_endpoint(bind, move || renderer.render())?;
        return Ok((application, None));
    }
    Ok((application, Some(report)))
}

pub(super) fn finish(report: Option<Arc<Prometheus>>) {
    if let Some(report) = report
        && io::stdout()
            .lock()
            .write_all(report.render().as_bytes())
            .is_err()
    {
        ferrum_observability::event("metrics.delivery_failed", Some(ServerError::State.code()));
    }
}
