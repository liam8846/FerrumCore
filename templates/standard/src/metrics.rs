use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::Arc;

use ferrum_http::{Application, RequestEvent, ServerError};
use ferrum_metrics::{Definition, Kind, Labels, Prometheus, Registry};

use super::MetricsKind;

type Sample = (&'static str, &'static str, u64);

pub(super) struct Report {
    requests: Prometheus,
    limits: Arc<ferrum_http::RateLimitStats>,
    #[cfg(feature = "auth")]
    auth: Arc<ferrum_module_auth::SessionStats>,
}

impl Report {
    fn samples(&self) -> impl Iterator<Item = Sample> {
        let limits = &self.limits;
        let http = [
            (
                "ferrum_http_rate_limit_sources",
                "保留的來源桶數",
                limits.sources() as u64,
            ),
            (
                "ferrum_http_rate_limit_per_ip_total",
                "單一來源超額拒絕次數",
                limits.per_ip() as u64,
            ),
            (
                "ferrum_http_rate_limit_global_total",
                "全域超額拒絕次數",
                limits.global() as u64,
            ),
            (
                "ferrum_http_rate_limit_preflight_total",
                "預檢超額拒絕次數",
                limits.preflight() as u64,
            ),
            (
                "ferrum_http_rate_limit_capacity_total",
                "來源桶容量不足次數",
                limits.capacity() as u64,
            ),
            (
                "ferrum_http_proxy_fallback_total",
                "代理來源退回對端次數",
                limits.proxy_fallback() as u64,
            ),
        ]
        .into_iter();
        #[cfg(feature = "redis")]
        let http = http.chain(
            Some(limits.redis_counts().unwrap_or_default())
                .into_iter()
                .flat_map(|(connections, failures)| {
                    [
                        (
                            "ferrum_redis_connections_total",
                            "Redis 驗證成功的連線總次數",
                            connections,
                        ),
                        (
                            "ferrum_redis_unknown_total",
                            "Redis 命令結果未明總次數",
                            failures,
                        ),
                    ]
                }),
        );
        #[cfg(feature = "auth")]
        let http = http
            .chain(self.login_samples())
            .chain(self.cleanup_samples());
        http
    }

    #[cfg(feature = "auth")]
    fn login_samples(&self) -> [Sample; 4] {
        let login = self.auth.login();
        [
            (
                "ferrum_auth_login_sources",
                "登入來源桶數",
                login.map_or(0, |s| s.sources() as u64),
            ),
            (
                "ferrum_auth_login_per_ip_total",
                "登入來源超額拒絕次數",
                login.map_or(0, |s| s.per_ip() as u64),
            ),
            (
                "ferrum_auth_login_capacity_total",
                "登入來源桶容量不足次數",
                login.map_or(0, |s| s.capacity() as u64),
            ),
            (
                "ferrum_auth_verification_busy_total",
                "密碼驗證容量不足次數",
                self.auth.verification_busy(),
            ),
        ]
    }

    #[cfg(feature = "auth")]
    fn cleanup_samples(&self) -> [Sample; 14] {
        let cleanup = self.auth.cleanup();
        [
            (
                "ferrum_auth_cleanup_runs_total",
                "開始的清理批次數",
                cleanup.runs(),
            ),
            (
                "ferrum_auth_cleanup_failures_total",
                "停止排程的清理失敗次數",
                cleanup.failures(),
            ),
            (
                "ferrum_auth_cleanup_contended_total",
                "其他副本清理中而略過的批次數",
                cleanup.contended(),
            ),
            (
                "ferrum_auth_cleanup_deferred_total",
                "延後清理次數",
                cleanup.deferred(),
            ),
            (
                "ferrum_auth_cleanup_deleted_total",
                "已刪除的工作階段及操作紀錄數",
                cleanup.deleted(),
            ),
            (
                "ferrum_auth_cleanup_last_success_timestamp_seconds",
                "最近成功清理的 Unix 秒數",
                cleanup.last_success(),
            ),
            (
                "ferrum_auth_cleanup_backoff_seconds",
                "目前清理退避秒數",
                cleanup.backoff(),
            ),
            (
                "ferrum_auth_cleanup_oldest_overdue_seconds",
                "最近成功觀測的最舊積壓超期秒數",
                cleanup.oldest_overdue_seconds(),
            ),
            (
                "ferrum_auth_cleanup_sample_timestamp_seconds",
                "此副本最近成功觀測積壓的 Unix 秒數，跨副本取最新樣本",
                cleanup.sampled_at(),
            ),
            (
                "ferrum_auth_cleanup_sample_failures_total",
                "此副本積壓觀測失敗次數",
                cleanup.sample_failures(),
            ),
            (
                "ferrum_auth_cleanup_full_streak_batches",
                "連續達批次上限的成功清理次數",
                cleanup.full_streak(),
            ),
            (
                "ferrum_auth_cleanup_duration_microseconds",
                "最近成功清理的耗時微秒數",
                cleanup.last_duration_micros(),
            ),
            (
                "ferrum_auth_cleanup_unknown_total",
                "清理結果未明次數",
                cleanup.unknown(),
            ),
            (
                "ferrum_auth_cleanup_configuration_total",
                "清理權限或結構錯誤次數",
                cleanup.configuration(),
            ),
        ]
    }

    fn register(&self, registry: &mut Registry) -> Result<(), ServerError> {
        let definitions: Vec<_> = self
            .samples()
            .map(|(name, description, _)| Definition {
                name,
                description,
                owner: if name.starts_with("ferrum_http_") {
                    "http"
                } else if name.starts_with("ferrum_redis_") {
                    "redis"
                } else {
                    "auth"
                },
                kind: if name.ends_with("_total") {
                    Kind::Count
                } else {
                    Kind::Gauge
                },
                labels: Labels::None,
                budget: 1,
            })
            .collect();
        registry
            .register(&definitions)
            .map_err(|_| ServerError::State)
    }

    fn render(&self) -> String {
        let mut output = self.requests.render();
        for (name, help, value) in self.samples() {
            let kind = if name.ends_with("_total") {
                "counter"
            } else {
                "gauge"
            };
            output.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {value}\n"
            ));
        }
        output
    }
}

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
    #[cfg(feature = "auth")] auth: Arc<ferrum_module_auth::SessionStats>,
) -> Result<(Application, Option<Arc<Report>>), ServerError> {
    if kind == MetricsKind::Off {
        return Ok((application, None));
    }
    let bind = if kind == MetricsKind::Http {
        Some(resolve_metrics_bind()?)
    } else {
        None
    };
    let mut registry = Registry::new(
        25 + 6
            + if cfg!(feature = "redis") { 2 } else { 0 }
            + if cfg!(feature = "auth") { 18 } else { 0 },
    )
    .map_err(|_| ServerError::State)?;
    let report = Arc::new(Report {
        requests: Prometheus::http(&mut registry).map_err(|_| ServerError::State)?,
        limits: application.rate_limit_stats(),
        #[cfg(feature = "auth")]
        auth,
    });
    report.register(&mut registry)?;
    let observer = Arc::clone(&report);
    let application = application.observe(move |event| match event {
        RequestEvent::Started => observer.requests.started(),
        RequestEvent::Finished { status, elapsed } => observer.requests.finished(status, elapsed),
    })?;
    if let Some(bind) = bind {
        let renderer = Arc::clone(&report);
        let application = application.metrics_endpoint(bind, move || renderer.render())?;
        return Ok((application, None));
    }
    Ok((application, Some(report)))
}

pub(super) async fn finish(
    report: Option<Arc<Report>>,
    end: std::time::Instant,
) -> Result<(), ServerError> {
    let Some(report) = report else {
        return Ok(());
    };
    if std::time::Instant::now() >= end {
        return Err(ServerError::Shutdown);
    }
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn_blocking(move || {
        let text = report.render();
        if std::time::Instant::now() >= end {
            return Err(ServerError::Shutdown);
        }
        io::stdout()
            .lock()
            .write_all(text.as_bytes())
            .map_err(ServerError::Io)
    });
    let result = tokio::time::timeout_at(end.into(), tasks.join_next()).await;
    match result {
        Ok(Some(Ok(Ok(())))) if std::time::Instant::now() < end => Ok(()),
        _ => {
            ferrum_observability::event(
                "metrics.delivery_failed",
                Some(ServerError::Shutdown.code()),
            );
            Err(ServerError::Shutdown)
        }
    }
}
