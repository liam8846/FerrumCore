//! 驗證入口在不同工作目錄的結束碼與機器可讀輸出。
#![forbid(unsafe_code)]

use std::io;
use std::process::Command;

#[test]
fn diagnostic_command_works_from_a_member() -> io::Result<()> {
    let result = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("doctor")
        .output()?;
    assert!(result.status.success());
    let lines = String::from_utf8(result.stdout).expect("驗證報告須為 UTF-8");
    let expected = ["rustc", "cargo", "rustfmt", "clippy"]
        .map(|step| format!(r#"{{"step":"{step}","status":"PASS"}}"#));
    assert_eq!(lines.lines().collect::<Vec<_>>(), expected);
    Ok(())
}

#[test]
fn invalid_arguments_never_start_a_check() -> io::Result<()> {
    for args in [
        vec![],
        vec!["missing"],
        vec!["fmt", "extra"],
        vec!["quick"],
        vec!["quick", "-p", "*"],
        vec!["quick", "-p", "xtask", "--workspace"],
        vec!["quick", "--affected", "extra"],
        vec!["release-plan", "publish"],
        vec!["new-module"],
        vec!["new-module", "a", "b"],
        vec!["release"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args(args)
            .output()?;
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    Ok(())
}
