use std::io::Write;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use tokio::task::JoinSet;
use tokio::time::timeout_at;

use super::ServerPlan;
use crate::{Application, ServerError};

const STARTUP_LIMIT: Duration = Duration::from_secs(300);
const FLUSH_LIMIT: Duration = Duration::from_secs(1);
const MAX_BLOCKING_THREADS: usize = 32;

/// 使用自訂 [`ServerPlan`] 啟動流程建立多執行緒 Tokio 執行期、安裝結構化日誌並協調限時排空與刷新。
///
/// 適用於需於讀取設定後依序初始化並反序釋放外部相依（如資料庫連線池與指標匯出器）的服務入口。
/// 當命令列包含 `--check` 且啟動失敗時，會於關閉期限內將安全診斷摘要寫入標準錯誤。
///
/// ```no_run
/// fn main() -> std::process::ExitCode {
///     ferrum_http::bootstrap_with_plan(env!("CARGO_CRATE_NAME"), async |plan| {
///         plan.prepare().await?;
///         plan.run(ferrum_http::Application::default()).await
///     })
/// }
/// ```
pub fn bootstrap_with_plan(
    crate_name: &'static str,
    start: impl AsyncFnOnce(&mut ServerPlan) -> Result<(), ServerError>,
) -> ExitCode {
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let mut plan = ServerPlan::new(Instant::now() + STARTUP_LIMIT);
    let status = runtime.block_on(execute(crate_name, &mut plan, start));
    runtime.shutdown_timeout(
        plan.shutdown_deadline()
            .saturating_duration_since(Instant::now()),
    );
    status
}

/// 以標準單一 [`Application`] 組裝流程啟動服務，自動處理執行期建立、日誌安裝／刷新與 `--check` 診斷。
///
/// ```no_run
/// fn main() -> std::process::ExitCode {
///     ferrum_http::bootstrap(env!("CARGO_CRATE_NAME"), || {
///         Ok(ferrum_http::Application::default())
///     })
/// }
/// ```
pub fn bootstrap(
    crate_name: &'static str,
    build: impl FnOnce() -> Result<Application, ServerError>,
) -> ExitCode {
    bootstrap_with_plan(crate_name, async move |plan| {
        plan.prepare().await?;
        plan.run(build()?).await
    })
}

async fn execute(
    crate_name: &'static str,
    plan: &mut ServerPlan,
    start: impl AsyncFnOnce(&mut ServerPlan) -> Result<(), ServerError>,
) -> ExitCode {
    let log_options = ferrum_observability::LogOptions::default().allow_target_prefix(crate_name);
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
    let mut tasks = JoinSet::new();
    tasks.spawn_blocking(move || {
        let mut delivered = true;
        if let Some((code, summary)) = diagnostic
            && std::env::args_os().skip(1).any(|arg| arg == "--check")
            && Instant::now() < end
        {
            delivered =
                writeln!(std::io::stderr().lock(), "檢查未通過：{code}（{summary}）").is_ok();
        }
        let left = end.saturating_duration_since(Instant::now());
        logs.flush_with_timeout(left.min(FLUSH_LIMIT)).is_ok() && delivered
    });
    let flushed = timeout_at(end.into(), tasks.join_next()).await;
    if result.is_ok() && matches!(flushed, Ok(Some(Ok(true)))) && Instant::now() < end {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
