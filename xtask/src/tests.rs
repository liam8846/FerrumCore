use super::*;

#[test]
fn verification_uses_the_invoking_checkout() -> io::Result<()> {
    let here = env::current_dir()?;
    let root = workspace_root(&here)?;
    assert!(here.starts_with(&root));
    assert_eq!(workspace_root(&root.join("crates/kernel/src"))?, root);
    let volume = root.ancestors().last().expect("絕對路徑應有根目錄");
    assert!(workspace_root(volume).is_err());
    Ok(())
}

#[test]
fn standalone_commands_match_the_verified_steps() {
    for (name, expected) in [
        ("doctor", DOCTOR),
        ("check", CHECK),
        ("features", FEATURES),
        ("lint", LINT),
        ("test", TEST),
        ("docs", DOCS),
        ("contracts", CONTRACTS),
        ("benchmark", BENCHMARK),
        ("soak", SOAK),
        ("pipeline", PIPELINE),
        ("coverage", COVERAGE),
        ("audit", AUDIT),
        ("templates", TEMPLATES),
        ("caddy", CADDY),
        ("auth-e2e", AUTH_E2E),
        ("auth-benchmark", AUTH_BENCHMARK),
        ("postgres", POSTGRES),
        ("postgres-local", POSTGRES_LOCAL),
        ("postgres-build", POSTGRES_BUILD),
    ] {
        assert_eq!(plan(name).as_deref(), Some(expected));
    }
    assert_eq!(plan("fmt"), Some(vec![("format-write", "cargo fmt --all")]));
}

#[test]
fn workspace_boundaries_are_checked_from_a_member() -> io::Result<()> {
    assert!(execute("core-dependencies")?);
    assert!(execute("dependency-graph")?);
    Ok(())
}

#[test]
fn verification_never_rewrites_sources() {
    let steps = plan("verify").expect("完整檢查應有執行計畫");
    for group in [
        DOCTOR,
        CHECK,
        LINT,
        TEST,
        DOCS,
        CONTRACTS,
        TEMPLATES,
        POSTGRES_BUILD,
        AUDIT,
    ] {
        assert!(group.iter().all(|step| steps.contains(step)));
    }
    assert!(!steps.contains(&("format-write", "cargo fmt --all")));
    assert!(!steps.contains(&("soak", "soak")));
    assert!(steps.iter().any(|(name, _)| *name == "source-rules"));
    assert!(
        POSTGRES
            .iter()
            .chain(POSTGRES_LOCAL)
            .chain(CADDY)
            .chain(AUTH_E2E)
            .chain(AUTH_BENCHMARK)
            .all(|item| !steps.contains(item))
    );
    assert!(POSTGRES.iter().any(|(_,command)|command.contains("--all-features") && !command.contains("--no-run")));
    assert!(plan("release").is_none());
}

#[test]
fn failures_preserve_later_results() -> io::Result<()> {
    let mut report = Vec::new();
    let passed = verify(
        &[("bad", "fail"), ("next", "ok")],
        |cmd| Ok(cmd == "ok"),
        &mut report,
    )?;
    assert!(!passed);
    assert_eq!(
        report,
        b"{\"step\":\"bad\",\"status\":\"FAIL\"}\n{\"step\":\"next\",\"status\":\"PASS\"}\n"
    );
    Ok(())
}

#[test]
fn missing_tool_blocks_success() -> io::Result<()> {
    let mut report = Vec::new();
    assert!(!verify(
        &[("tool", "missing")],
        |_| Err(io::ErrorKind::NotFound.into()),
        &mut report
    )?);
    assert!(report.windows(5).any(|window| window == b"ERROR"));
    Ok(())
}
