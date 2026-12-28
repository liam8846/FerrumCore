use ferrum_http::{
    ApiError, Application, Endpoint, ModuleBundle, ModuleConfig, ModuleConfigDiagnostic, Reply,
    RequestContext, ServerError,
};
use serde::{Deserialize, Serialize};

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

pub(super) fn register(
    application: Application,
    #[cfg(feature = "openapi")] catalog: &mut ferrum_openapi::Catalog,
) -> Result<Application, ServerError> {
    let endpoint = endpoint()?;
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

fn endpoint() -> Result<Endpoint, ServerError> {
    Ok(Endpoint::post(
        "example.greet",
        "/api/v1/greet",
        move |ctx: RequestContext, input: Input| {
            async move {
                let prefix = ctx
                    .typed_config::<ferrum_module_example::ExampleConfig>()
                    .and_then(ferrum_module_example::ExampleConfig::greeting_prefix);
                let message = ferrum_module_example::greet_with(prefix, &input.name)
                    .map_err(ApiError::from)?;
                Ok(Reply::ok(Greeting { message }))
            }
        },
    )?
    .public())
}
