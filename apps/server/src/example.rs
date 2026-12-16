use ferrum_http::{
    ApiError, Application, Endpoint, HttpMethod, ModuleBundle, ModuleConfig, Reply, RequestContext,
    ServerError,
};
use serde::{Deserialize, Serialize};
#[cfg(feature = "postgres")]
use std::sync::Arc;

#[derive(Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
struct Input {
    #[cfg_attr(feature = "openapi", schema(min_length = 1, max_length = 64))]
    name: String,
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct Greeting {
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExampleSettings {
    greeting_prefix: Option<String>,
}

#[cfg(feature = "postgres")]
pub(super) type Store = Option<Arc<ferrum_db_postgres::Database>>;
#[cfg(not(feature = "postgres"))]
pub(super) type Store = ();

pub(super) fn register(application: Application, store: Store) -> Result<Application, ServerError> {
    let endpoint = endpoint(store)?;
    #[cfg(feature = "openapi")]
    let application = {
        let catalog = ferrum_openapi::Catalog::default();
        let catalog = describe(catalog, &endpoint)?;
        catalog.attach(application)?
    };
    let bundle = ModuleBundle::new(ferrum_module_example::descriptor()?, [endpoint])
        .with_config_validator(validate_config);
    application.register_module(bundle)
}

fn validate_config(section: Option<&ModuleConfig>) -> Result<(), ServerError> {
    let Some(section) = section else {
        return Ok(());
    };
    let parsed: ExampleSettings = section
        .deserialize()
        .map_err(|_| ServerError::InvalidRoute)?;
    ferrum_module_example::ExampleConfig::new(parsed.greeting_prefix)
        .map_err(|_| ServerError::InvalidRoute)?;
    Ok(())
}

fn endpoint(store: Store) -> Result<Endpoint, ServerError> {
    Endpoint::public_json_with_context(
        HttpMethod::Post,
        "example.greet",
        "/api/v1/greet",
        move |ctx: RequestContext, input: Input| {
            #[cfg(feature = "postgres")]
            let store = store.clone();
            #[cfg(not(feature = "postgres"))]
            let _ = store;
            async move {
                let prefix = ctx
                    .module_config::<ExampleSettings>()?
                    .and_then(|cfg| cfg.greeting_prefix);
                let message = ferrum_module_example::greet_with(prefix.as_deref(), &input.name)
                    .map_err(ApiError::from)?;
                #[cfg(feature = "postgres")]
                if let Some(database) = &store {
                    persist_greeting(database, ctx.request_id(), &message)
                        .await
                        .map_err(|err| ApiError::from_error(&err))?;
                }
                Ok(Reply::ok(Greeting { message }))
            }
        },
    )
}

#[cfg(feature = "postgres")]
async fn persist_greeting(
    database: &ferrum_db_postgres::Database,
    operation_id: String,
    message: &str,
) -> Result<(), ferrum_db_postgres::PostgresError> {
    let msg = message.to_owned();
    database
        .transaction(
            ferrum_db_postgres::Isolation::ReadCommitted,
            database.operation_deadline(),
            async move |conn| {
                ferrum_db_postgres::sqlx::query(
                    "INSERT INTO ferrum_example.greetings (operation_id, message) VALUES ($1, $2)",
                )
                .bind(operation_id)
                .bind(msg)
                .execute(conn)
                .await?;
                Ok(())
            },
        )
        .await
}

#[cfg(feature = "openapi")]
fn describe(
    mut catalog: ferrum_openapi::Catalog,
    endpoint: &Endpoint,
) -> Result<ferrum_openapi::Catalog, ServerError> {
    catalog
        .describe::<Input, Greeting>(endpoint)
        .map_err(|_| ServerError::InvalidRoute)?;
    Ok(catalog)
}
