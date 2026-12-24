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
    Ok(())
}
