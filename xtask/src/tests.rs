use super::*;

#[test]
fn auth_prefetches_both_workspaces_and_never_measures_after_failure() -> io::Result<()> {
    for fail in 1..=4 {
        let mut calls = Vec::new();
        let mut report = Vec::new();
        let success = verify(
            AUTH_BENCHMARK,
            |command| {
                assert_eq!(command, "auth-benchmark");
                run_auth_commands(|step| {
                    calls.push(step.to_owned());
                    Ok(calls.len() != fail)
                })
            },
            &mut report,
        )?;
        assert_eq!(success, fail == 4);
        assert_eq!(calls.len(), fail.min(3));
        assert_eq!(
            calls.first().map(String::as_str),
            Some("cargo fetch --locked")
        );
        if fail >= 2 {
            assert_eq!(
                calls.get(1).map(String::as_str),
                Some("cargo fetch --locked --manifest-path tests/postgres/Cargo.toml")
            );
        }
        if fail >= 3 {
            assert!(
                calls
                    .last()
                    .is_some_and(|s| s.starts_with("cargo test --frozen --release "))
            );
        }
        let status = if success { "PASS" } else { "FAIL" };
        assert_eq!(
            report,
            format!("{{\"step\":\"auth-benchmark\",\"status\":\"{status}\"}}\n").as_bytes()
        );
    }
    Ok(())
}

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
        ("facade-powerset", EXHAUSTIVE),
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
        ("http2", HTTP2),
        ("http2-linux", HTTP2_LINUX),
        ("exports", EXPORTS),
        ("stack", STACK),
        ("jwt", JWT),
        ("redis", REDIS),
        ("caddy", CADDY),
        ("auth-e2e", AUTH_E2E),
        ("auth-benchmark", AUTH_BENCHMARK),
        ("postgres", POSTGRES),
        ("postgres-local", POSTGRES_LOCAL),
        ("postgres-linux", POSTGRES_LINUX),
        ("auth-linux", AUTH_LINUX),
        ("postgres-build", POSTGRES_BUILD),
    ] {
        assert_eq!(plan(name).as_deref(), Some(expected));
    }
    assert_eq!(plan("fmt"), Some(vec![("format-write", "cargo fmt --all")]));
}

#[test]
fn workspace_boundaries_are_checked_from_a_member() -> io::Result<()> {
    assert!(execute("core-dependencies")?);
    let root = workspace_root(&env::current_dir()?)?;
    assert_eq!(plan("features").as_deref(), Some(FEATURES));
    assert!(CHECK.contains(&("dependency-graph", "dependency-graph")));
    graph::check_member(&root)?;
    Ok(())
}

#[test]
fn ci_partitions_cover_every_local_verification_step_once() {
    let mut expected = plan("verify").expect("完整驗證計畫");
    let mut actual = ["ci-quality", "ci-tests", "ci-templates"]
        .into_iter()
        .flat_map(|part| plan(part).expect("分組計畫"))
        .collect::<Vec<_>>();
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(expected, actual);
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
            .chain(POSTGRES_LINUX)
            .chain(AUTH_LINUX)
            .chain(EXPORTS)
            .chain(STACK)
            .chain(REDIS)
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
