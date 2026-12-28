use super::*;

#[test]
fn public_diagnostics_keep_error_identity_without_private_causes() {
    use ServerError::*;
    let route_error =
        ServerError::invalid_route(RouteDiagnostic::new(RouteIssue::InvalidPath).with_path("/bad"));
    let module_doc = ServerError::module_config(ModuleConfigDiagnostic::invalid_document(
        "example".parse().expect("有效模組"),
    ));
    let module_val = ServerError::module_config(ModuleConfigDiagnostic::invalid_value(
        "example".parse().expect("有效模組"),
        Some("greeting_prefix"),
        Some(error_code!("example.invalid_prefix")),
    ));
    for (error, code) in [
        (Io(std::io::Error::other("private")), "server.io"),
        (route_error, "server.invalid_route"),
        (module_doc, "config.invalid_document"),
        (module_val, "config.invalid_value"),
        (RestartRequired, "server.restart_required"),
        (Unstable, "server.unstable_source"),
        (Argument, "server.argument"),
        (Dependency, "server.dependency"),
        (State, "server.invalid_state"),
        (Shutdown, "server.shutdown_timeout"),
    ] {
        assert_eq!(error.code().as_str(), code);
        let summary = error.check_summary();
        assert!(!format!("{error:?} {error} {summary}").contains("private"));
    }
}

#[tokio::test]
async fn problem_json_never_exposes_internal_route_or_module_diagnostics() {
    let route = ServerError::invalid_route(
        RouteDiagnostic::new(RouteIssue::ModulePrefixMismatch)
            .with_module("secret_mod".parse().expect("有效模組"))
            .with_endpoint("other.hidden")
            .with_path("/api/v1/internal_secret")
            .with_field("http.cookies_enabled"),
    );
    let module_err = ServerError::module_config(ModuleConfigDiagnostic::invalid_value(
        "example".parse().expect("有效模組"),
        Some("greeting_prefix"),
        Some(error_code!("example.invalid_prefix")),
    ));
    for (server_error, expected_code) in [
        (route, "server.invalid_route"),
        (module_err, "config.invalid_value"),
    ] {
        let response = crate::problem::finalize(
            ApiError::from_error(&server_error).into_response(),
            crate::fixtures::ids(),
            None,
            "urn:test:",
            false,
        );
        let body = crate::fixtures::json(response).await;
        let text = body.to_string();
        assert_eq!(
            body.get("code").and_then(serde_json::Value::as_str),
            Some(expected_code)
        );
        for leaked in [
            "secret_mod",
            "other.hidden",
            "internal_secret",
            "cookies_enabled",
            "greeting_prefix",
            "example.invalid_prefix",
            "模組",
            "端點",
        ] {
            assert!(!text.contains(leaked), "不應對外洩漏 {leaked}: {text}");
        }
    }
}

#[test]
fn route_and_module_diagnostics_format_clear_local_locations() {
    let route = RouteDiagnostic::new(RouteIssue::DuplicateRoutePath)
        .with_module("demo".parse().expect("有效模組"))
        .with_endpoint("demo.echo")
        .with_path("/api/v1/echo")
        .with_field("http.port");
    let text = route.to_string();
    for expected in [
        "模組 demo",
        "端點 demo.echo",
        "路徑 /api/v1/echo",
        "欄位 http.port",
        "重複登錄相同的 HTTP 方法與路徑",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let validation =
        ValidationErrors::new("greeting_prefix", error_code!("example.invalid_prefix"));
    let module =
        ModuleConfigDiagnostic::from_validation("example".parse().expect("有效模組"), &validation);
    let text = module.to_string();
    assert!(text.contains("example"));
    assert!(text.contains("greeting_prefix"));
    assert!(text.contains("example.invalid_prefix"));
}

#[test]
fn lower_layers_retain_their_specific_contract() {
    let kernel = ferrum_kernel::KernelError::InvalidModuleId;
    assert_eq!(ServerError::from(kernel).code(), kernel.metadata().code());
    let runtime = ferrum_runtime::RuntimeError::Closed;
    let code = runtime.metadata().code();
    assert_eq!(ServerError::from(runtime).code(), code);
    let config = ferrum_config::Loader::default()
        .port(0)
        .err()
        .expect("無效的連接埠");
    let code = config.metadata().code();
    assert_eq!(ServerError::from(config).code(), code);
}
