//! FerrumCore 本機伺服器。預設只組裝健康端點，業務模組明確選配。
#![forbid(unsafe_code)]

use std::process::ExitCode;

use ferrum_http::Application;

#[cfg(feature = "example")]
mod example;

fn main() -> ExitCode {
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .max_blocking_threads(32)
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let mut plan = ferrum_http::ServerPlan::new(
        std::time::Instant::now() + std::time::Duration::from_secs(300),
    );
    let status = runtime.block_on(execute(&mut plan));
    runtime.shutdown_timeout(
        plan.shutdown_deadline()
            .saturating_duration_since(std::time::Instant::now()),
    );
    status
}

async fn execute(plan: &mut ferrum_http::ServerPlan) -> ExitCode {
    let log_options =
        ferrum_observability::LogOptions::default().allow_target_prefix(env!("CARGO_CRATE_NAME"));
    let Ok(logs) = ferrum_observability::install_with(log_options) else {
        return ExitCode::FAILURE;
    };
    let result = start(plan).await;
    let end = plan.shutdown_deadline();
    let diagnostic = result
        .as_ref()
        .err()
        .map(|error| (error.code(), error.check_summary()));
    if let Some((code, _)) = &diagnostic {
        ferrum_observability::event("server.failed", Some(*code));
    }
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn_blocking(move || {
        use std::io::Write;
        let mut delivered = true;
        if let Some((code, summary)) = diagnostic
            && std::env::args_os().skip(1).any(|arg| arg == "--check")
            && std::time::Instant::now() < end
        {
            delivered =
                writeln!(std::io::stderr().lock(), "檢查未通過：{code}（{summary}）").is_ok();
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        logs.flush_with_timeout(left.min(std::time::Duration::from_secs(1)))
            .is_ok()
            && delivered
    });
    let flushed = tokio::time::timeout_at(end.into(), tasks.join_next()).await;
    if result.is_ok() && matches!(flushed, Ok(Some(Ok(true)))) && std::time::Instant::now() < end {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn start(plan: &mut ferrum_http::ServerPlan) -> Result<(), ferrum_http::ServerError> {
    plan.prepare().await?;
    let application = Application::default();
    #[cfg(feature = "example")]
    let application = example::register(application)?;
    plan.run(application).await
}
