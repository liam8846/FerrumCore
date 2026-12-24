//! FerrumCore 本機與反向代理服務入口。預設只組裝健康端點，業務模組明確選配。
#![forbid(unsafe_code)]

use std::process::ExitCode;

use ferrum_http::{Application, ServerError};

#[cfg(feature = "example")]
mod example;
#[cfg(feature = "metrics")]
mod metrics;
#[cfg(feature = "postgres")]
mod postgres;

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

#[derive(Default)]
struct RuntimeDeps {
    #[cfg(feature = "auth")]
    stats: std::sync::Arc<ferrum_module_auth::SessionStats>,
    #[cfg(feature = "postgres")]
    database: Option<std::sync::Arc<ferrum_db_postgres::Database>>,
}

fn assemble(deps: &RuntimeDeps) -> Result<Application, ServerError> {
    let application = Application::default();
    #[cfg(feature = "openapi")]
    let catalog = ferrum_openapi::Catalog::default();
    #[cfg(all(feature = "example", feature = "openapi"))]
    let mut catalog = catalog;
    #[cfg(feature = "example")]
    let application = {
        #[cfg(feature = "postgres")]
        let store = deps.database.clone();
        #[cfg(not(feature = "postgres"))]
        let store = ();
        example::register(
            application,
            store,
            #[cfg(feature = "openapi")]
            &mut catalog,
        )?
    };
    #[cfg(not(feature = "postgres"))]
    let _ = deps;
    #[cfg(all(feature = "postgres", not(feature = "example")))]
    let _ = &deps.database;
    #[cfg(all(feature = "auth", feature = "openapi"))]
    let application = ferrum_module_auth::SessionHttp::attach_openapi_observed(
        application,
        deps.database.clone(),
        catalog,
        deps.stats.clone(),
    )?;
    #[cfg(all(feature = "auth", not(feature = "openapi")))]
    let application = ferrum_module_auth::SessionHttp::attach_observed(
        application,
        deps.database.clone(),
        deps.stats.clone(),
    )?;
    #[cfg(all(not(feature = "auth"), feature = "openapi"))]
    let application = catalog.attach(application)?;
    Ok(application)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum MetricsKind {
    Off,
    Stdout,
    Http,
}

fn parse_metrics_kind() -> Result<MetricsKind, ServerError> {
    match std::env::var_os("FERRUM_METRICS") {
        None => Ok(MetricsKind::Off),
        Some(value) if value == "off" => Ok(MetricsKind::Off),
        Some(value) if value == "stdout" => Ok(MetricsKind::Stdout),
        Some(value) if value == "http" => Ok(MetricsKind::Http),
        _ => Err(ServerError::Argument),
    }
}

fn enabled(key: &str, mode: &str) -> Result<bool, ServerError> {
    match std::env::var_os(key) {
        None => Ok(false),
        Some(value) if value == "off" => Ok(false),
        Some(value) if value == mode => Ok(true),
        _ => Err(ServerError::Argument),
    }
}

async fn start() -> Result<(), ServerError> {
    if std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--schema" || arg == "--openapi")
    {
        let application = assemble(&RuntimeDeps::default())?;
        return ferrum_http::run(application).await;
    }
    let metrics_kind = parse_metrics_kind()?;
    let required = enabled("FERRUM_POSTGRES", "required")?;
    if (metrics_kind != MetricsKind::Off && !cfg!(feature = "metrics"))
        || (required && !cfg!(feature = "postgres"))
    {
        return Err(ServerError::Argument);
    }
    #[cfg(feature = "postgres")]
    let database = postgres::connect(required).await?;
    let deps = RuntimeDeps {
        #[cfg(feature = "auth")]
        stats: Default::default(),
        #[cfg(feature = "postgres")]
        database: database.clone(),
    };
    let application = assemble(&deps)?;
    #[cfg(feature = "metrics")]
    let (application, report) = metrics::install(
        application,
        metrics_kind,
        #[cfg(feature = "auth")]
        deps.stats,
    )?;
    #[cfg(feature = "postgres")]
    let application = postgres::attach(application, database.as_ref())?;
    let result = ferrum_http::run(application).await;
    #[cfg(feature = "postgres")]
    let closed = postgres::close(database).await;
    #[cfg(feature = "metrics")]
    metrics::finish(report);
    result?;
    #[cfg(feature = "postgres")]
    closed?;
    Ok(())
}
