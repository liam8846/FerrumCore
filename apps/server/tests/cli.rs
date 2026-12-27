//! 驗證服務組裝、編譯開關及不開啟連接埠的命令列預檢。
#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ferrumcore-server"));
    command
        .env_remove("FERRUM_POSTGRES")
        .env_remove("FERRUM_METRICS")
        .env_remove("FERRUM_METRICS_BIND")
        .env_remove("FERRUM_DB_PORT");
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("FERRUM__"))
        {
            command.env_remove(name);
        }
    }
    command
}

#[test]
fn unsupported_modes_and_missing_required_secrets_fail_before_listening() -> std::io::Result<()> {
    for (name, mode) in [
        ("FERRUM_POSTGRES", "required"),
        ("FERRUM_POSTGRES", "optional"),
        ("FERRUM_METRICS", "external"),
    ] {
        let output = command().env(name, mode).arg("--check").output()?;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("PASSWORD_FILE"));
    }
    Ok(())
}

#[test]
fn auth_requires_compiled_support_and_explicit_dependencies() -> std::io::Result<()> {
    let output = command()
        .arg("--check")
        .env("FERRUM__MODULES__AUTH__ENABLED", "true")
        .output()?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    if cfg!(feature = "auth") {
        assert!(stderr.contains("檢查未通過：server.dependency"), "{stderr}");
    } else {
        assert!(
            stderr.contains("檢查未通過：runtime.module.not_compiled"),
            "{stderr}"
        );
        assert!(stderr.contains("auth"), "{stderr}");
    }
    Ok(())
}

#[test]
fn metrics_need_an_explicit_mode_and_never_pollute_schema_output() -> std::io::Result<()> {
    let plain = command().arg("--check").output()?;
    assert!(!String::from_utf8_lossy(&plain.stdout).contains("ferrum_http_"));
    let metrics = command()
        .env("FERRUM_METRICS", "stdout")
        .arg("--check")
        .output()?;
    assert_eq!(metrics.status.success(), cfg!(feature = "metrics"));
    assert_eq!(
        String::from_utf8_lossy(&metrics.stdout).contains("ferrum_http_requests_total"),
        cfg!(feature = "metrics")
    );
    let metrics_http = command()
        .env("FERRUM_METRICS", "http")
        .env("FERRUM_METRICS_BIND", "127.0.0.1:9091")
        .arg("--check")
        .output()?;
    assert_eq!(metrics_http.status.success(), cfg!(feature = "metrics"));
    assert!(!String::from_utf8_lossy(&metrics_http.stdout).contains("ferrum_http_requests_total"));
    for bad_bind in ["0.0.0.0:9090", "127.0.0.1:0", "not-an-addr"] {
        let invalid_bind = command()
            .env("FERRUM_METRICS", "http")
            .env("FERRUM_METRICS_BIND", bad_bind)
            .arg("--check")
            .output()?;
        assert!(!invalid_bind.status.success(), "{bad_bind}");
    }
    let schema = command()
        .env("FERRUM_METRICS", "stdout")
        .arg("--schema")
        .output()?;
    assert!(schema.status.success());
    assert!(serde_json::from_slice::<serde_json::Value>(&schema.stdout).is_ok());
    Ok(())
}

#[test]
fn contract_export_is_static_and_excludes_inactive_modules()
-> Result<(), Box<dyn std::error::Error>> {
    let output = command()
        .env("FERRUM_POSTGRES", "required")
        .arg("--openapi")
        .output()?;
    assert_eq!(output.status.success(), cfg!(feature = "openapi"));
    if cfg!(feature = "openapi") {
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(doc.get("paths"), Some(&serde_json::json!({})));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("/health"));
    }
    let enabled = command()
        .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
        .env("FERRUM_METRICS", "stdout")
        .arg("--openapi")
        .output()?;
    assert_eq!(
        enabled.status.success(),
        cfg!(all(feature = "example", feature = "openapi"))
    );
    if enabled.status.success() {
        let doc: serde_json::Value = serde_json::from_slice(&enabled.stdout)?;
        let path = "/paths/~1api~1v1~1greet/post/operationId";
        assert_eq!(doc.pointer(path), Some(&serde_json::json!("example.greet")));
        assert_eq!(
            doc.pointer("/components/schemas/Input/properties/name/maxLength"),
            Some(&serde_json::json!(64))
        );
        assert_eq!(
            doc.pointer("/components/schemas/Input/additionalProperties"),
            Some(&serde_json::Value::Bool(false))
        );
        assert!(
            doc.pointer("/components/schemas/Greeting/properties/message")
                .is_some()
        );
    }
    Ok(())
}

#[test]
fn schema_is_available_without_loading_configuration() -> std::io::Result<()> {
    let output = command()
        .arg("--schema")
        .env("FERRUM__INVALID", "unknown")
        .output()?;
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("request_timeout"));
    assert!(output.stderr.is_empty());
    Ok(())
}

#[test]
fn module_activation_enforces_compile_time_selection() -> std::io::Result<()> {
    let default = command().args(["--check", "--port", "3131"]).output()?;
    assert!(default.status.success());
    let enabled = command()
        .arg("--check")
        .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
        .output()?;
    assert_eq!(enabled.status.success(), cfg!(feature = "example"));
    if cfg!(feature = "example") {
        let invalid_cfg = command()
            .arg("--check")
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .env("FERRUM__MODULES__EXAMPLE__GREETING_PREFIX", "   ")
            .output()?;
        assert!(!invalid_cfg.status.success());
        let stderr = String::from_utf8_lossy(&invalid_cfg.stderr);
        assert!(
            stderr.contains("檢查未通過：config.invalid_value"),
            "{stderr}"
        );
        assert!(stderr.contains("example"), "{stderr}");
        assert!(stderr.contains("greeting_prefix"), "{stderr}");
        assert!(stderr.contains("example.invalid_prefix"), "{stderr}");
        assert!(!stderr.contains("server.invalid_route"), "{stderr}");

        let secret_prefix = format!("secret-prefix-{}", "x".repeat(40));
        let too_long = command()
            .arg("--check")
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .env("FERRUM__MODULES__EXAMPLE__GREETING_PREFIX", &secret_prefix)
            .output()?;
        assert!(!too_long.status.success());
        let stderr = String::from_utf8_lossy(&too_long.stderr);
        assert!(
            stderr.contains("檢查未通過：config.invalid_value"),
            "{stderr}"
        );
        assert!(stderr.contains("greeting_prefix"), "{stderr}");
        assert!(!stderr.contains(&secret_prefix), "{stderr}");

        let unknown_key = command()
            .arg("--check")
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .env("FERRUM__MODULES__EXAMPLE__UNKNOWN_KEY", "secret-val-999")
            .output()?;
        assert!(!unknown_key.status.success());
        let stderr = String::from_utf8_lossy(&unknown_key.stderr);
        assert!(
            stderr.contains("檢查未通過：config.invalid_document"),
            "{stderr}"
        );
        assert!(stderr.contains("example"), "{stderr}");
        assert!(!stderr.contains("secret-val-999"), "{stderr}");
    }
    Ok(())
}

#[test]
fn invalid_overrides_fail_before_listening_and_are_never_logged() -> std::io::Result<()> {
    for (key, value) in [
        ("FERRUM__UNKNOWN", "private"),
        ("FERRUM__HTTP__PORT", "private-too-long-value"),
    ] {
        let output = command().arg("--check").env(key, value).output()?;
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("server.failed"));
        assert!(error.contains("檢查未通過：config."), "{error}");
        assert!(!error.contains(value));
    }
    Ok(())
}
