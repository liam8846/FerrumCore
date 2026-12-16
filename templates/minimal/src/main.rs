//! FerrumCore 本機伺服器。預設只組裝健康端點，業務模組明確選配。
#![forbid(unsafe_code)]

use std::process::ExitCode;

use ferrum_http::Application;

#[cfg(feature = "example")]
mod example;

#[tokio::main]
async fn main() -> ExitCode {
    let log_options =
        ferrum_observability::LogOptions::default().allow_target_prefix(env!("CARGO_CRATE_NAME"));
    let Ok(logs) = ferrum_observability::install_with(log_options) else {
        return ExitCode::FAILURE;
    };
    let status = match start().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let code = error.code();
            ferrum_observability::event("server.failed", Some(code));
            if std::env::args_os().skip(1).any(|arg| arg == "--check") {
                use std::io::Write;
                let _ = writeln!(std::io::stderr().lock(), "檢查未通過：{code}");
            }
            ExitCode::FAILURE
        }
    };
    if !matches!(
        tokio::task::spawn_blocking(move || logs.flush()).await,
        Ok(Ok(()))
    ) {
        return ExitCode::FAILURE;
    }
    status
}

async fn start() -> Result<(), ferrum_http::ServerError> {
    let application = Application::default();
    #[cfg(feature = "example")]
    let application = example::register(application)?;
    ferrum_http::run(application).await
}
