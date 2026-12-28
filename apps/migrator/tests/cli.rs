//! 獨立的遷移入口必須明確選擇動作，計畫模式不讀取任何秘密。
#![forbid(unsafe_code)]

use std::process::Command;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ferrumcore-migrator"));
    command
        .env_remove("FERRUM_DB_PORT")
        .env("FERRUM_DB_NAME", "never-echo-this-name");
    command
}

#[test]
fn invalid_or_unconfigured_invocations_never_apply_changes() -> std::io::Result<()> {
    for (args, expected_code, expected_hint) in [
        (vec![], "migrator.invalid_command", "請指定 --plan"),
        (
            vec!["--plan", "--apply"],
            "migrator.invalid_command",
            "請指定 --plan",
        ),
        (
            vec!["--unknown"],
            "migrator.invalid_command",
            "請指定 --plan",
        ),
        (vec!["--apply"], "postgres.", "（"),
        (vec!["--check"], "postgres.", "（"),
    ] {
        let output = command().args(args).output()?;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("遷移工作未完成："), "{stderr}");
        assert!(stderr.contains(expected_code), "{stderr}");
        assert!(stderr.contains(expected_hint), "{stderr}");
        assert!(!stderr.contains("never-echo-this-name"));
    }
    Ok(())
}

#[test]
fn offline_plan_lists_stable_revisions_and_digests_only() -> std::io::Result<()> {
    let output = command().arg("--plan").output()?;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let auth = if cfg!(feature = "auth-storage") {
        15
    } else {
        0
    };
    let example = if cfg!(feature = "example") { 2 } else { 0 };
    assert_eq!(stdout.lines().count(), auth + example);
    let revisions = (1..=auth)
        .map(|v| ("auth", v))
        .chain((1..=example).map(|v| ("example", v)));
    for ((module, version), line) in revisions.zip(stdout.lines()) {
        let prefix = format!("{module}@{version} sha256=");
        let digest = line.strip_prefix(&prefix).expect("符合計畫順序");
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    Ok(())
}
