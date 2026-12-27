//! FerrumCore 本機與反向代理服務入口。預設只組裝健康端點，業務模組明確選配。
#![forbid(unsafe_code)]

use std::process::ExitCode;

use ferrum_http::{Application, ServerError};

#[cfg(feature = "example")]
mod example;
#[cfg(feature = "jwt")]
mod identity;
#[cfg(feature = "metrics")]
mod metrics;
#[cfg(feature = "postgres")]
mod postgres;

fn main() -> ExitCode {
    ferrum_http::bootstrap_with_plan(env!("CARGO_CRATE_NAME"), start)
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
    #[cfg(feature = "redis")]
    let application = application.with_redis();
    #[cfg(feature = "openapi")]
    let catalog = ferrum_openapi::Catalog::default();
    #[cfg(all(any(feature = "example", feature = "jwt"), feature = "openapi"))]
    let mut catalog = catalog;
    #[cfg(feature = "jwt")]
    let application = identity::register(
        application,
        #[cfg(feature = "openapi")]
        &mut catalog,
    )?;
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

async fn start(plan: &mut ferrum_http::ServerPlan) -> Result<(), ServerError> {
    let end = plan.prepare().await?;
    if std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--schema" || arg == "--openapi")
    {
        return plan.run(assemble(&RuntimeDeps::default())?).await;
    }
    let metrics_kind = parse_metrics_kind()?;
    let required = enabled("FERRUM_POSTGRES", "required")?;
    if (metrics_kind != MetricsKind::Off && !cfg!(feature = "metrics"))
        || (required && !cfg!(feature = "postgres"))
        || std::time::Instant::now() >= end
    {
        return Err(ServerError::Argument);
    }
    #[cfg(feature = "postgres")]
    let database = postgres::connect(required, end).await?;
    let deps = RuntimeDeps {
        #[cfg(feature = "auth")]
        stats: Default::default(),
        #[cfg(feature = "postgres")]
        database: database.clone(),
    };
    #[cfg(feature = "metrics")]
    let mut report = None;
    let result = async {
        let application = assemble(&deps)?;
        #[cfg(feature = "metrics")]
        let application = {
            let (installed, output) = metrics::install(
                application,
                metrics_kind,
                #[cfg(feature = "auth")]
                deps.stats,
            )?;
            report = output;
            installed
        };
        #[cfg(feature = "postgres")]
        let application = postgres::attach(application, database.as_ref())?;
        plan.run(application).await
    }
    .await;
    #[cfg(feature = "postgres")]
    let closed = postgres::close(database, plan.shutdown_deadline()).await;
    #[cfg(feature = "metrics")]
    let delivered = metrics::finish(report, plan.shutdown_deadline()).await;
    result?;
    #[cfg(feature = "postgres")]
    closed?;
    #[cfg(feature = "metrics")]
    delivered?;
    Ok(())
}
