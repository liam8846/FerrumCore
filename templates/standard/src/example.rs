use ferrum_http::{
    ApiError, Application, Endpoint, ModuleBundle, ModuleConfig, ModuleConfigDiagnostic, Reply,
    RequestContext, ServerError,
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

pub(super) fn register(
    application: Application,
    store: Store,
    #[cfg(feature = "openapi")] catalog: &mut ferrum_openapi::Catalog,
) -> Result<Application, ServerError> {
    let endpoint = endpoint(store)?;
    #[cfg(feature = "openapi")]
    catalog
        .describe::<Input, Greeting>(&endpoint)
        .map_err(|_| {
            ServerError::invalid_route(
                ferrum_http::RouteDiagnostic::new(ferrum_http::RouteIssue::InvalidContract)
                    .with_endpoint(endpoint.id())
                    .with_path(endpoint.path()),
            )
        })?;
    let bundle = ModuleBundle::new(ferrum_module_example::descriptor()?, [endpoint])
        .with_typed_config(load_config);
    application.register_module(bundle)
}

fn load_config(
    section: Option<&ModuleConfig>,
) -> Result<ferrum_module_example::ExampleConfig, ServerError> {
    let Some(section) = section else {
        return Ok(ferrum_module_example::ExampleConfig::default());
    };
    let module = ferrum_module_example::descriptor()?.id().clone();
    let parsed: ExampleSettings = section.deserialize().map_err(|_| {
        ServerError::module_config(ModuleConfigDiagnostic::invalid_document(module.clone()))
    })?;
    ferrum_module_example::ExampleConfig::new(parsed.greeting_prefix).map_err(|err| {
        ServerError::module_config(ModuleConfigDiagnostic::from_validation(module, &err))
    })
}

fn endpoint(store: Store) -> Result<Endpoint, ServerError> {
    Ok(Endpoint::post(
        "example.greet",
        "/api/v1/greet",
        move |ctx: RequestContext, input: Input| {
            #[cfg(feature = "postgres")]
            let store = store.clone();
            #[cfg(not(feature = "postgres"))]
            let () = store;
            async move {
                let prefix = ctx
                    .typed_config::<ferrum_module_example::ExampleConfig>()
                    .and_then(ferrum_module_example::ExampleConfig::greeting_prefix);
                let message = ferrum_module_example::greet_with(prefix, &input.name)
                    .map_err(ApiError::from)?;
                #[cfg(feature = "postgres")]
                if let Some(database) = &store {
                    persist_greeting(database, &ctx, &message)
                        .await
                        .map_err(|err| ApiError::from_error(&err))?;
                }
                Ok(Reply::ok(Greeting { message }))
            }
        },
    )?
    .public())
}

#[cfg(feature = "postgres")]
async fn persist_greeting(
    database: &ferrum_db_postgres::Database,
    ctx: &RequestContext,
    message: &str,
) -> Result<(), ferrum_db_postgres::PostgresError> {
    let operation_id = ctx.request_id();
    let msg = message.to_owned();
    database
        .transaction(
            ferrum_db_postgres::Isolation::ReadCommitted,
            ctx.lifetime().deadline().into(),
            async move |conn| {
                ferrum_db_postgres::sqlx::query(
                    "INSERT INTO ferrum_example.greetings (operation_id, message) VALUES ($1, $2)",
                )
                .bind(operation_id)
                .bind(msg)
                .execute(conn)
                .await?;
                ctx.mark_mutation(ferrum_error::error_code!("db.commit_unknown"));
                Ok(())
            },
        )
        .await
}
