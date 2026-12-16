use std::sync::Arc;
use std::time::Duration;

use ferrum_db_postgres::{ConnectionSettings, Database, Role};
use ferrum_error::FerrumError;
use ferrum_health::Check;
use ferrum_http::{Application, ServerError};

fn failed(error: impl FerrumError) -> ServerError {
    ferrum_observability::event("database.failed", Some(error.metadata().code()));
    ServerError::Dependency
}

pub(super) async fn connect(required: bool) -> Result<Option<Arc<Database>>, ServerError> {
    if !required {
        return Ok(None);
    }
    let settings = ConnectionSettings::from_env(Role::Service)
        .await
        .map_err(failed)?;
    let database = Arc::new(Database::connect(settings).await.map_err(failed)?);
    Ok(Some(database))
}

pub(super) fn attach(
    application: Application,
    database: Option<&Arc<Database>>,
) -> Result<Application, ServerError> {
    let Some(database) = database else {
        return Ok(application);
    };
    let plan = Arc::new(load_plan()?);
    let check = Check {
        id: "postgres.compatible".parse()?,
        owner: "postgres".parse()?,
        required: true,
        timeout: Duration::from_secs(2),
        ttl: Duration::from_secs(9),
    };
    let shared = Arc::clone(database);
    application.require(check, move || {
        let database = Arc::clone(&shared);
        let plan = Arc::clone(&plan);
        async move { database.compatible(&plan).await.is_ok() }
    })
}

fn load_plan() -> Result<ferrum_migration::Plan, ServerError> {
    #[cfg(feature = "example")]
    {
        ferrum_migration::Plan::merge([ferrum_module_example::migrations().map_err(failed)?])
            .map_err(failed)
    }
    #[cfg(not(feature = "example"))]
    {
        ferrum_migration::Plan::merge([]).map_err(failed)
    }
}

pub(super) async fn close(database: Option<Arc<Database>>) -> Result<(), ServerError> {
    if let Some(database) = database {
        database.close().await.map_err(failed)?;
    }
    Ok(())
}
