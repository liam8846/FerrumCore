use ferrum_http::{
    ApiError, Application, Endpoint, ModuleBundle, ModuleConfig, ModuleConfigDiagnostic, Reply,
    RequestContext, ServerError,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    name: String,
}

#[derive(Serialize)]
struct Greeting {
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExampleSettings {
    greeting_prefix: Option<String>,
}

pub(super) fn register(application: Application) -> Result<Application, ServerError> {
    let endpoint = Endpoint::post(
        "example.greet",
        "/api/v1/greet",
        |ctx: RequestContext, input: Input| async move {
            let prefix = ctx
                .module_config::<ExampleSettings>()?
                .and_then(|cfg| cfg.greeting_prefix);
            let message = ferrum_module_example::greet_with(prefix.as_deref(), &input.name)
                .map_err(ApiError::from)?;
            Ok(Reply::ok(Greeting { message }))
        },
    )?
    .public();
    let bundle = ModuleBundle::new(ferrum_module_example::descriptor()?, [endpoint])
        .with_config_validator(validate_config);
    application.register_module(bundle)
}

fn validate_config(section: Option<&ModuleConfig>) -> Result<(), ServerError> {
    let Some(section) = section else {
        return Ok(());
    };
    let module = ferrum_module_example::descriptor()?.id().clone();
    let parsed: ExampleSettings = section.deserialize().map_err(|_| {
        ServerError::module_config(ModuleConfigDiagnostic::invalid_document(module.clone()))
    })?;
    ferrum_module_example::ExampleConfig::new(parsed.greeting_prefix).map_err(|err| {
        ServerError::module_config(ModuleConfigDiagnostic::from_validation(module, &err))
    })?;
    Ok(())
}
