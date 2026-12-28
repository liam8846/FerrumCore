//! 確認複製後的設定、功能開關及命令列契約。
#![forbid(unsafe_code)]

use std::process::Command;

fn command() -> Command {
    let mut app = Command::new(env!("CARGO_BIN_EXE_ferrumcore-minimal"));
    app.env_clear().current_dir(env!("CARGO_MANIFEST_DIR"));
    app
}

#[test]
fn default_configuration_accepts_no_external_services() {
    let result = command().arg("--check").output().expect("執行檢查");
    assert!(result.status.success());
    let invalid = command()
        .args(["--check", "--port", "0"])
        .output()
        .expect("命令列錯誤");
    assert!(!invalid.status.success());
}

#[test]
fn enabled_module_must_be_compiled_into_the_application() {
    let result = command()
        .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
        .arg("--check")
        .output()
        .expect("檢查組裝");
    assert_eq!(result.status.success(), cfg!(feature = "example"));
    if cfg!(feature = "example") {
        let invalid = command()
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .env("FERRUM__MODULES__EXAMPLE__GREETING_PREFIX", "   ")
            .arg("--check")
            .output()
            .expect("檢查無效模組設定");
        assert!(!invalid.status.success());
        let stderr = String::from_utf8_lossy(&invalid.stderr);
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
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .env("FERRUM__MODULES__EXAMPLE__GREETING_PREFIX", &secret_prefix)
            .arg("--check")
            .output()
            .expect("檢查超長模組前綴");
        assert!(!too_long.status.success());
        let stderr = String::from_utf8_lossy(&too_long.stderr);
        assert!(
            stderr.contains("檢查未通過：config.invalid_value"),
            "{stderr}"
        );
        assert!(stderr.contains("greeting_prefix"), "{stderr}");
        assert!(!stderr.contains(&secret_prefix), "{stderr}");

        let unknown_key = command()
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .env("FERRUM__MODULES__EXAMPLE__UNKNOWN_KEY", "secret-val-999")
            .arg("--check")
            .output()
            .expect("檢查未知模組欄位");
        assert!(!unknown_key.status.success());
        let stderr = String::from_utf8_lossy(&unknown_key.stderr);
        assert!(
            stderr.contains("檢查未通過：config.invalid_document"),
            "{stderr}"
        );
        assert!(stderr.contains("example"), "{stderr}");
        assert!(!stderr.contains("secret-val-999"), "{stderr}");
    }
}

#[test]
fn unknown_configuration_does_not_disclose_the_raw_input() {
    let result = command()
        .env("FERRUM__INVALID", "private-value")
        .arg("--check")
        .output()
        .expect("拒絕未知鍵");
    assert!(!result.status.success());
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    assert!(diagnostic.contains("server.failed"));
    assert!(diagnostic.contains("檢查未通過：config."), "{diagnostic}");
    assert!(!diagnostic.contains("private-value"));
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
    assert!(
        stderr.contains("檢查未通過：runtime.module.not_compiled"),
        "{stderr}"
    );
    assert!(stderr.contains("auth"), "{stderr}");
    Ok(())
}
