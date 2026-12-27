use super::*;
use proptest::prelude::*;

#[test]
fn role_names_and_inputs_are_fixed_and_disjoint() {
    assert_eq!(Role::Service.name(), "ferrum_service");
    assert_ne!(
        Role::Service.password_variable(),
        Role::Migrator.password_variable()
    );
    assert_eq!(Role::Migrator.name(), "ferrum_migrator");
    assert!(Role::Service.budget().is_ok_and(|b| b.maximum() == 4));
    assert!(Role::Migrator.budget().is_ok_and(|b| b.maximum() == 1));
}

#[test]
fn names_reject_options_and_secret_files_accept_one_line_only() {
    for name in [
        "",
        "name?x",
        "-x",
        "9name",
        "A",
        "台",
        "data/base",
        &"a".repeat(64),
    ] {
        assert!(!valid_name(name));
    }
    assert!(valid_name("test_case_1"));
    assert!(valid_name(&"a".repeat(63)));
    for secret in [
        &b""[..],
        b"  ",
        b"first\nsecond",
        b"one\n\n",
        b"nul\0",
        b"\xff",
    ] {
        assert!(parse_secret(secret).is_err());
    }
    for secret in [&b"test"[..], b"test\r\n", b"test\n"] {
        assert!(parse_secret(secret).is_ok_and(|v| v.expose_secret() == "test"));
    }
}

#[tokio::test]
async fn file_limits_are_checked_before_connecting() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file = path.join("Cargo.toml");
    let end = Instant::now() + Duration::from_secs(3);
    let issue = SettingsIssue::CaFileUnreadable;
    assert!(read_file(path, 4096, end, issue).is_err());
    assert!(read_file(&file, 8, end, issue).is_err());
    assert!(read_file(&file, 4096, end, issue).is_ok());
    assert!(read_file(&file, 4096, Instant::now(), issue).is_err());
    assert_eq!(
        ConnectionSettings::local(Role::Service, 0, "test".into(), &file, &file)
            .await
            .err(),
        Some(PostgresError::InvalidSetting(SettingsIssue::InvalidPort))
    );
    assert_eq!(
        ConnectionSettings::local(Role::Service, 5432, "/".into(), &file, &file)
            .await
            .err(),
        Some(PostgresError::InvalidSetting(
            SettingsIssue::InvalidDatabaseName
        ))
    );
    assert_eq!(
        ConnectionSettings::local(Role::Service, 5432, "test".into(), &file, &file)
            .await
            .err(),
        Some(PostgresError::InvalidSetting(SettingsIssue::InvalidCaPem))
    );
    assert!(valid_host("db.internal"));
    assert!(valid_host("10.0.0.5"));
    assert!(valid_host("::1"));
    assert!(!valid_host(""));
    assert!(!valid_host("bad host"));
    assert!(!valid_host("db/path"));
    assert!(!valid_host("*"));
    assert_eq!(
        ConnectionSettings::remote(
            Role::Service,
            "bad host".into(),
            5432,
            "app".into(),
            &file,
            &file,
        )
        .await
        .err(),
        Some(PostgresError::InvalidSetting(SettingsIssue::InvalidHost))
    );
}

fn sample_settings() -> ConnectionSettings {
    ConnectionSettings {
        role: Role::Service,
        budget: Role::Service.budget().expect("預設預算"),
        instances: 1,
        host: "127.0.0.1".into(),
        port: 5432,
        database: "app".into(),
        statement_cache: 64,
        ca: b"-----BEGIN CERTIFICATE-----".to_vec(),
        password: SecretString::from("secret"),
    }
}

#[test]
fn driver_initialization_queues_off_runtime_and_cannot_exceed_the_parent_deadline()
-> Result<(), Box<dyn std::error::Error>> {
    use tokio::time::{Instant as Clock, advance};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .start_paused(true)
        .build()?;
    runtime.block_on(async {
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let blocking = tokio::task::spawn_blocking(move || {
            ready.send(()).expect("等待測試執行緒");
            held.recv_timeout(Duration::from_secs(5))
                .expect("受限的阻塞池協調");
        });
        started.await?;
        let end = Clock::now() + Duration::from_secs(1);
        let pending = sample_settings().options_until(end.into_std());
        tokio::pin!(pending);
        std::future::poll_fn(|cx| {
            assert!(
                pending.as_mut().poll(cx).is_pending(),
                "不可在非同步執行緒初始化 SQLx"
            );
            std::task::Poll::Ready(())
        })
        .await;
        advance(Duration::from_secs(2)).await;
        assert_eq!(
            pending.await.err(),
            Some(ferrum_db::Failure::Timeout.into())
        );
        release.send(())?;
        blocking.await?;
        Ok(())
    })
}

#[test]
fn env_overrides_adjust_pool_budget_instances_and_statement_cache() {
    let configured = sample_settings()
        .apply_env_overrides(&|key| match key {
            "FERRUM_DB_MAX_CONNECTIONS" => Some("12".into()),
            "FERRUM_DB_MAX_WAITERS" => Some("24".into()),
            "FERRUM_DB_ACQUIRE_TIMEOUT_MS" => Some("1500".into()),
            "FERRUM_DB_OPERATION_TIMEOUT_MS" => Some("8000".into()),
            "FERRUM_DB_INSTANCES" => Some("3".into()),
            "FERRUM_DB_STATEMENT_CACHE" => Some("128".into()),
            _ => None,
        })
        .expect("合法覆寫");
    assert_eq!(configured.budget.maximum(), 12);
    assert_eq!(configured.budget.admissions(), 36);
    assert_eq!(configured.budget.acquire(), Duration::from_millis(1500));
    assert_eq!(configured.budget.operation(), Duration::from_millis(8000));
    assert_eq!(configured.instances, 3);
    assert_eq!(configured.statement_cache, 128);
}

#[test]
fn env_overrides_reject_invalid_budget_and_instance_values() {
    for (key, value, expected) in [
        (
            "FERRUM_DB_MAX_CONNECTIONS",
            "0",
            SettingsIssue::InvalidBudget,
        ),
        (
            "FERRUM_DB_MAX_CONNECTIONS",
            "257",
            SettingsIssue::InvalidBudget,
        ),
        (
            "FERRUM_DB_ACQUIRE_TIMEOUT_MS",
            "9000",
            SettingsIssue::InvalidBudget,
        ),
        (
            "FERRUM_DB_STATEMENT_CACHE",
            "513",
            SettingsIssue::InvalidBudget,
        ),
        ("FERRUM_DB_INSTANCES", "0", SettingsIssue::InvalidInstances),
        (
            "FERRUM_DB_INSTANCES",
            "bad",
            SettingsIssue::InvalidInstances,
        ),
    ] {
        let err = sample_settings()
            .apply_env_overrides(&|k| (k == key).then(|| value.into()))
            .err();
        assert_eq!(
            err,
            Some(PostgresError::InvalidSetting(expected)),
            "{key}={value}"
        );
    }
}

#[test]
fn dns_rejects_any_host_address_and_all_targets_reject_forbidden_environment() {
    let forbidden = Err(PostgresError::InvalidSetting(SettingsIssue::ForbiddenPgEnv));
    for host in ["db.internal", "localhost", "127.0.0.1", "::1"] {
        for key in ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGPASSWORD"] {
            assert_eq!(checked_address(host, |name| name == key), forbidden);
            assert_eq!(
                checked_address(host, |name| name == key || name == "PGHOSTADDR"),
                forbidden
            );
        }
    }
    for name in ["db.internal", "localhost", "cluster-1", "DB.EXAMPLE"] {
        assert_eq!(checked_address(name, |_| false), Ok(None));
        assert_eq!(checked_address(name, |key| key == "PGHOSTADDR"), forbidden);
    }
}

proptest! {
    #[test]
    fn pg_host_address_cannot_override_the_selected_destination(
        v4 in any::<[u8; 4]>(),
        v6 in any::<[u8; 16]>(),
        suffix in any::<u64>(),
        inherited in any::<bool>(),
    ) {
        let present = |key: &str| key == "PGHOSTADDR" && inherited;
        for ip in [IpAddr::from(v4), IpAddr::from(v6)] {
            prop_assert_eq!(checked_address(&ip.to_string(), present), Ok(Some(ip)));
        }
        let host = format!("db-{suffix}.internal");
        prop_assert!(valid_host(&host));
        let outcome = checked_address(&host, present);
        if inherited {
            prop_assert_eq!(outcome, Err(PostgresError::InvalidSetting(SettingsIssue::ForbiddenPgEnv)));
        } else {
            prop_assert_eq!(outcome, Ok(None));
        }
    }
}
