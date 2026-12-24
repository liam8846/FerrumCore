use std::error::Error;
use std::io;
use std::time::Duration;

use ferrum_error::{ErrorCategory, FerrumError};
use proptest::prelude::*;

use super::*;

#[test]
fn environment_timeouts_obey_custom_prefix_and_size_limits() -> Result<(), ConfigError> {
    let config = Loader::default()
        .environment(
            "APP",
            [
                ("APP__RUNTIME__PREPARE_TIMEOUT", "10ms"),
                ("APP__RUNTIME__DRAIN_TIMEOUT", "2s"),
                ("APP__RUNTIME__REQUEST_TIMEOUT", "34ms"),
                ("FERRUM__HTTP__PORT", "1"),
            ],
        )?
        .load()?;
    assert_eq!(config.prepare_timeout(), Duration::from_millis(10));
    assert_eq!(config.drain_timeout(), Duration::from_secs(2));
    assert_eq!(config.request_timeout(), Duration::from_millis(34));
    assert_eq!(config.port().get(), 3000);
    let oversized = "1".repeat(257);
    assert!(
        Loader::default()
            .environment("APP", [("APP__HTTP__PORT", oversized.as_str())])
            .is_err_and(|e| e.issue() == Issue::Capacity)
    );
    Ok(())
}

#[test]
fn higher_priority_wins_regardless_of_insertion_order() -> Result<(), Box<dyn Error>> {
    let settings = Loader::development()
        .port(8080)?
        .toml(
            Source::Profile,
            "http.port = 7000\nruntime.prepare_timeout = '2s'",
        )?
        .toml(Source::Local, "runtime.request_timeout = '3s'")?
        .toml(
            Source::DefaultFile,
            "version = 1\nhttp.port = 4000\nruntime.drain_timeout = '3s'",
        )?
        .toml(
            Source::Module("user".parse()?),
            "modules.user.enabled = true",
        )?
        .toml(Source::Remote, "runtime.request_timeout = '10s'")?
        .environment(
            "FERRUM",
            [
                ("FERRUM__RUNTIME__MAX_IN_FLIGHT", "77"),
                ("FERRUM__HTTP__PORT", "8000"),
                ("FERRUM__MODULES__USER__ENABLED", "false"),
                ("FERRUM__MODULES__USER_INFO__ENABLED", "true"),
                ("IGNORED", "hidden"),
            ],
        )?
        .load()?;
    assert_eq!(settings.port().get(), 8080);
    assert_eq!(settings.max_in_flight().get(), 77);
    assert_eq!(settings.prepare_timeout(), Duration::from_secs(2));
    assert_eq!(settings.request_timeout(), Duration::from_secs(10));
    assert_eq!(settings.drain_timeout(), Duration::from_secs(3));
    assert_eq!(
        settings.enabled().map(ModuleId::as_str).collect::<Vec<_>>(),
        ["user_info"]
    );
    assert_eq!(settings.origin("http.port"), Some(&Source::CommandLine));
    assert_eq!(
        settings.origin("runtime.drain_timeout"),
        Some(&Source::DefaultFile)
    );
    assert_eq!(
        settings.origin("modules.user.enabled"),
        Some(&Source::Environment)
    );
    assert_eq!(settings.origin("unknown"), None);
    Ok(())
}

#[test]
fn defaults_enable_no_modules_and_require_no_external_service() -> Result<(), ConfigError> {
    let settings = Loader::default().load()?;
    assert_eq!(settings.enabled().len(), 0);
    assert_eq!(settings.port().get(), 3000);
    assert_eq!(settings.max_in_flight().get(), 256);
    assert_eq!(settings.request_timeout(), Duration::from_secs(5));
    assert_eq!(settings.origin("http.port"), Some(&Source::BuiltIn));
    assert!(crate::schema().contains("additionalProperties"));
    assert!(crate::schema().contains("max_in_flight"));
    Ok(())
}

#[test]
fn invalid_sources_cannot_be_masked_by_valid_overrides() -> Result<(), ConfigError> {
    for raw in [
        "version = 2",
        "version = -1",
        "HTTP.port = 10",
        "http.port = 1\nhttp.port = 2",
        "runtime.unknown = 3",
        "runtime.max_in_flight = 4097",
        "http.port = 0",
        "http.port = 65536",
        "http.port = '8080'",
        "http.port = true",
        "modules.a.enabled = 'true'",
        "modules.a.a.b.c.d.e = 1",
        "modules.'a.b'.enabled = true",
        "http.bind = 'not-an-ip'",
        "http.allowed_hosts = []",
        "http.allowed_hosts = ['*']",
        "http.trusted_proxies = ['127.0.0.1']",
        "http.allowed_origins = ['*']",
        "http.allowed_origins = ['http://example.com']",
        "modules.Invalid.enabled = true",
        "runtime.prepare_timeout = '1.2s'",
        "runtime.request_timeout = '0s'",
    ] {
        assert!(
            Loader::default()
                .port(9999)?
                .toml(Source::DefaultFile, raw)
                .is_err(),
            "{raw}"
        );
    }
    Ok(())
}

#[test]
fn source_scope_cannot_be_escalated_by_priority() -> Result<(), Box<dyn Error>> {
    for (source, content) in [
        (Source::Local, ""),
        (
            Source::Module("user".parse()?),
            "modules.auth.enabled = true",
        ),
        (Source::Remote, "modules.auth.enabled = true"),
        (Source::Profile, "version = 1"),
        (Source::CommandLine, "http.port = 8000"),
        (Source::BuiltIn, "version = 1"),
        (Source::Environment, "http.port = 8080"),
    ] {
        assert!(
            Loader::default()
                .toml(source, content)
                .is_err_and(|e| e.issue() == Issue::ForbiddenSource)
        );
    }
    let twice = Loader::default()
        .toml(Source::Profile, "")?
        .toml(Source::Profile, "");
    assert!(twice.is_err_and(|e| e.issue() == Issue::DuplicateSource));
    Ok(())
}

#[test]
fn unreadable_sources_never_become_empty_documents() -> Result<(), ConfigError> {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("private sample"))
        }
    }
    let failure = Loader::default()
        .read(Source::DefaultFile, Broken)
        .err()
        .expect("無法讀取時應回傳錯誤");
    assert_eq!(failure.issue(), Issue::Unreadable);
    assert!(failure.source().is_some());
    assert!(!format!("{failure:?} {failure}").contains("private"));
    assert_eq!(
        Loader::default()
            .read(Source::DefaultFile, io::empty())?
            .load()?
            .enabled()
            .len(),
        0
    );
    Ok(())
}

#[test]
fn diagnostics_preserve_causes_without_echoing_secrets() {
    for input in [
        "private_sample = ",
        "runtime.max_in_flight = 'private_sample'",
    ] {
        let error = Loader::default()
            .toml(Source::DefaultFile, input)
            .err()
            .expect("不可信輸入應拒絕");
        assert!(error.source().is_some());
        assert!(!format!("{error:?} {error}").contains("private_sample"));
        assert_eq!(error.metadata().category(), ErrorCategory::Configuration);
        assert_eq!(error.metadata().code().as_str(), "config.invalid_document");
        assert!(matches!(error.field(), "$" | "runtime.max_in_flight"));
    }
}

#[test]
fn environment_rejects_ambiguous_spelling_and_type_coercion() {
    let port = "FERRUM__HTTP__PORT";
    for (key, value) in [
        ("ferrum__HTTP__PORT", "9000"),
        ("FERRUM__HTTP__Port", "9000"),
        ("FERRUM__HTTP.PORT", "8080"),
        ("FERRUM__OTHER", "1"),
        ("FERRUM__MODULES__USER__ENABLED", "TRUE"),
        (port, "0"),
        (port, "+1"),
        (port, "090"),
        (port, "1 "),
        (port, ""),
        (port, "65536"),
        (port, "1\nfoo = 4"),
    ] {
        assert!(
            Loader::default()
                .environment("FERRUM", [(key, value)])
                .is_err()
        );
    }
    assert!(
        Loader::default()
            .environment("FERRUM", [(port, "1"), (port, "2")])
            .is_err_and(|e| e.issue() == Issue::DuplicateSource)
    );
    assert!(Loader::default().environment("bad", []).is_err());
}

#[test]
fn input_size_and_combined_module_count_are_bounded() -> Result<(), ConfigError> {
    for length in [MAX_BYTES - 1, MAX_BYTES, MAX_BYTES + 1] {
        let raw = " ".repeat(length);
        assert_eq!(
            Loader::default()
                .read(Source::Profile, raw.as_bytes())
                .is_ok(),
            length <= MAX_BYTES
        );
    }
    let raw = (0..128)
        .map(|i| format!("modules.m{i}.enabled=true\n"))
        .collect::<String>();
    let settings = Loader::default().toml(Source::Profile, &raw)?.load()?;
    assert_eq!(settings.enabled().len(), 128);
    let extra = Loader::default()
        .toml(Source::Profile, &raw)?
        .toml(Source::DefaultFile, "modules.extra.enabled = true")?
        .load();
    assert!(extra.is_err_and(|e| e.issue() == Issue::Capacity));
    Ok(())
}

#[test]
fn reload_distinguishes_equivalent_units_and_mixed_updates() -> Result<(), ConfigError> {
    let old = Loader::default().load()?;
    let same = Loader::default()
        .toml(Source::Profile, "runtime.request_timeout = '5000ms'")?
        .load()?;
    assert!(old.changes(&same).dynamic.is_empty());
    assert_eq!(old, same);
    assert_ne!(
        old.origin("runtime.request_timeout"),
        same.origin("runtime.request_timeout")
    );
    let different = Loader::default().toml(Source::Profile,
        "runtime.max_in_flight=1\nhttp.port=88\nruntime.drain_timeout='2s'\nmodules.a.enabled=true")?.load()?;
    let diff = old.changes(&different);
    assert_eq!(diff.restart, ["http.port", "runtime.max_in_flight"]);
    assert_eq!(diff.dynamic, ["runtime.drain_timeout"]);
    assert_eq!(diff.modules.len(), 1);
    Ok(())
}

#[test]
fn module_custom_settings_and_proxy_options_merge_and_diff_correctly() -> Result<(), Box<dyn Error>>
{
    #[derive(serde::Deserialize, Debug, Eq, PartialEq)]
    #[serde(deny_unknown_fields)]
    struct ExampleCfg {
        greeting_prefix: String,
        max_len: u8,
    }
    let settings = Loader::default()
        .toml(
            Source::DefaultFile,
            "[http]\nallowed_hosts=['localhost','API.Example.COM']\ntrusted_proxies=['127.0.0.1/32','::1/128']\nallowed_origins=['https://app.example.com']\n[modules.example]\nenabled=true\ngreeting_prefix='Hi'\nmax_len=16",
        )?
        .toml(
            Source::Module("example".parse()?),
            "modules.example.greeting_prefix = 'Hello'",
        )?
        .load()?;
    assert_eq!(settings.allowed_hosts(), ["localhost", "api.example.com"]);
    assert_eq!(settings.trusted_proxies().len(), 2);
    assert_eq!(settings.allowed_origins(), ["https://app.example.com"]);
    let id: ModuleId = "example".parse()?;
    let parsed: ExampleCfg = settings.module_config(&id)?.expect("模組應有自訂設定");
    assert_eq!(
        parsed,
        ExampleCfg {
            greeting_prefix: "Hello".into(),
            max_len: 16,
        }
    );
    assert_eq!(
        settings.origin("modules.example.greeting_prefix"),
        Some(&Source::Module(id.clone()))
    );
    let updated = Loader::default()
        .toml(
            Source::DefaultFile,
            "[http]\nallowed_hosts=['localhost','api.example.com']\ntrusted_proxies=['127.0.0.1/32']\n[modules.example]\nenabled=true\ngreeting_prefix='Hey'\nmax_len=16",
        )?
        .load()?;
    let diff = settings.changes(&updated);
    assert!(diff.restart.is_empty());
    assert_eq!(
        diff.dynamic,
        ["http.trusted_proxies", "http.allowed_origins"]
    );
    assert_eq!(diff.modules, BTreeSet::from([id]));
    Ok(())
}

#[test]
fn http_limits_and_rate_settings_validate_and_reload_dynamically() -> Result<(), ConfigError> {
    let defaults = Loader::default().load()?;
    assert_eq!(defaults.max_request_bytes(), 16_384);
    assert_eq!(defaults.max_response_bytes(), 65_536);
    assert_eq!(defaults.rate_limit_per_sec(), 128);
    assert_eq!(defaults.rate_limit_burst(), 256);

    for invalid in [
        "http.max_request_bytes = 1023",
        "http.max_request_bytes = 1048577",
        "http.max_response_bytes = 512",
        "http.max_response_bytes = 4194305",
        "http.rate_limit_per_sec = 0",
        "http.rate_limit_per_sec = 100001",
        "http.rate_limit_burst = 0",
        "http.rate_limit_burst = 100001",
    ] {
        assert!(
            Loader::default()
                .toml(Source::DefaultFile, invalid)
                .is_err(),
            "{invalid}"
        );
    }

    let custom = Loader::default()
        .environment(
            "FERRUM",
            [
                ("FERRUM__HTTP__MAX_REQUEST_BYTES", "32768"),
                ("FERRUM__HTTP__MAX_RESPONSE_BYTES", "131072"),
                ("FERRUM__HTTP__RATE_LIMIT_PER_SEC", "500"),
                ("FERRUM__HTTP__RATE_LIMIT_BURST", "1000"),
            ],
        )?
        .load()?;
    assert_eq!(custom.max_request_bytes(), 32_768);
    assert_eq!(custom.max_response_bytes(), 131_072);
    assert_eq!(custom.rate_limit_per_sec(), 500);
    assert_eq!(custom.rate_limit_burst(), 1000);

    let diff = defaults.changes(&custom);
    assert!(diff.restart.is_empty());
    assert_eq!(
        diff.dynamic,
        [
            "http.max_request_bytes",
            "http.max_response_bytes",
            "http.rate_limit_per_sec",
            "http.rate_limit_burst",
        ]
    );
    Ok(())
}

proptest! {
    #[test]
    fn merging_is_deterministic(low in 1u16..=u16::MAX, high in 1u16..=u16::MAX) {
        let doc = format!("http.port = {low}");
        let a = Loader::default().toml(Source::DefaultFile, &doc).and_then(|l| l.port(high)).and_then(Loader::load);
        let b = Loader::default().port(high).and_then(|l| l.toml(Source::DefaultFile, &doc)).and_then(Loader::load);
        let a = a.expect("合法連接埠應可合併");
        let b = b.expect("來源順序不影響合法性");
        prop_assert_eq!(a.port().get(), high);
        prop_assert_eq!(a, b);
    }

    #[test]
    fn arbitrary_input_only_yields_valid_snapshots(chars in prop::collection::vec(any::<char>(), 0..256)) {
        let raw: String = chars.into_iter().collect();
        if let Ok(snapshot) = Loader::default().toml(Source::Profile, &raw).and_then(Loader::load) {
            prop_assert!(snapshot.max_in_flight().get() <= 4096);
            prop_assert!(snapshot.enabled().len() <= 128);
        }
    }
}

#[test]
fn cookie_settings_fail_closed_and_support_atomic_cors_updates() -> Result<(), ConfigError> {
    for raw in [
        "http.cookies_enabled = true",
        "[http]\ncookies_enabled=true\ntrusted_proxies=['0.0.0.0/0']",
        "[http]\ncookies_enabled=true\ntrusted_proxies=['::/0']",
        "http.cookie_same_site = 'none'",
        "http.cookie_same_site = 'off'",
        "http.allow_credentials = true",
        "http.allowed_origins = ['null']",
        "http.allowed_origins = ['*']",
        "[http]\ncookies_enabled=true\ntrusted_proxies=['127.0.0.1/32']\nallow_credentials=true",
        "[http]\ncookies_enabled=true\ntrusted_proxies=['127.0.0.1/32']\nallow_credentials=true\nallowed_origins=['http://localhost']",
    ] {
        assert!(
            Loader::default()
                .toml(Source::DefaultFile, raw)
                .and_then(Loader::load)
                .is_err(),
            "{raw}"
        );
    }
    let base = Loader::default().toml(
        Source::DefaultFile,
        "[http]\ncookies_enabled=true\ntrusted_proxies=['127.0.0.1/32']",
    )?;
    let old = Loader::default().load()?;
    let same_origin = base.load()?;
    assert_eq!(old.changes(&same_origin).restart, ["http.cookies_enabled"]);
    assert_eq!(same_origin.cookie_same_site(), crate::SameSite::Strict);
    let next = Loader::default()
        .environment(
            "APP",
            [
                ("APP__HTTP__COOKIES_ENABLED", "true"),
                ("APP__HTTP__TRUSTED_PROXIES", "127.0.0.1/32"),
                ("APP__HTTP__ALLOWED_ORIGINS", "https://ui.example.com:443"),
                ("APP__HTTP__ALLOW_CREDENTIALS", "true"),
            ],
        )?
        .load()?;
    assert_eq!(next.allowed_origins(), ["https://ui.example.com"]);
    assert_eq!(
        same_origin.changes(&next).dynamic,
        ["http.allowed_origins", "http.allow_credentials"]
    );
    assert!(next.allow_credentials());
    Ok(())
}

#[test]
fn source_limits_merge_and_classify_reload_changes() -> Result<(), ConfigError> {
    let defaults = Loader::default().load()?;
    assert_eq!(
        (defaults.per_ip_rate_per_sec(), defaults.per_ip_burst()),
        (16, 32)
    );
    assert_eq!(
        (
            defaults.preflight_rate_per_sec(),
            defaults.preflight_burst()
        ),
        (64, 128)
    );
    assert_eq!(defaults.per_ip_idle(), Duration::from_secs(300));
    assert_eq!(defaults.per_ip_capacity(), 16_384);
    let custom = Loader::default()
        .toml(Source::DefaultFile, "http.per_ip_burst=4")?
        .environment(
            "FERRUM",
            [
                ("FERRUM__HTTP__PER_IP_RATE_PER_SEC", "2"),
                ("FERRUM__HTTP__PER_IP_BURST", "6"),
                ("FERRUM__HTTP__PER_IP_CAPACITY", "100"),
                ("FERRUM__HTTP__PER_IP_IDLE_SECS", "60"),
                ("FERRUM__HTTP__PREFLIGHT_RATE_PER_SEC", "5"),
                ("FERRUM__HTTP__PREFLIGHT_BURST", "10"),
            ],
        )?
        .load()?;
    assert_eq!(
        (custom.per_ip_rate_per_sec(), custom.per_ip_burst()),
        (2, 6)
    );
    assert_eq!(custom.per_ip_idle(), Duration::from_secs(60));
    assert_eq!(custom.per_ip_capacity(), 100);
    assert_eq!(
        (custom.preflight_rate_per_sec(), custom.preflight_burst()),
        (5, 10)
    );
    let changes = defaults.changes(&custom);
    assert_eq!(changes.restart, ["http.per_ip_capacity"]);
    assert_eq!(
        changes.dynamic,
        [
            "http.per_ip_rate_per_sec",
            "http.per_ip_burst",
            "http.per_ip_idle_secs",
            "http.preflight_rate_per_sec",
            "http.preflight_burst"
        ]
    );
    Ok(())
}

#[test]
fn invalid_source_limits_are_rejected_before_publication() {
    for field in [
        "per_ip_rate_per_sec=129",
        "per_ip_burst=257",
        "per_ip_capacity=1048577",
        "per_ip_idle_secs=86401",
        "preflight_rate_per_sec=100001",
        "preflight_burst=100001",
        "per_ip_rate_per_sec=0",
        "per_ip_burst=0",
        "per_ip_capacity=0",
        "per_ip_idle_secs=0",
        "preflight_rate_per_sec=0",
        "preflight_burst=0",
    ] {
        let result = Loader::default()
            .toml(Source::DefaultFile, &format!("http.{field}"))
            .and_then(Loader::load);
        assert!(result.is_err(), "{field}");
    }
}

proptest! {
    #[test]
    fn implicit_source_limits_follow_smaller_global_budgets(rate in 1u32..=128, burst in 1u32..=256) {
        let doc = format!("[http]\nrate_limit_per_sec={rate}\nrate_limit_burst={burst}");
        let actual = Loader::default().toml(Source::DefaultFile,&doc).and_then(Loader::load).expect("全域額度合法");
        prop_assert_eq!(actual.per_ip_rate_per_sec(),rate.min(16));
        prop_assert_eq!(actual.per_ip_burst(),burst.min(32));
    }
}

#[test]
fn authentication_activation_and_policy_require_restart() -> Result<(), ConfigError> {
    let parse = |raw: &str| Loader::default().toml(Source::DefaultFile, raw)?.load();
    let disabled = parse("[modules.auth]\nenabled=false")?;
    let active = parse("[modules.auth]\nenabled=true\nconcurrency=1")?;
    let changed = parse("[modules.auth]\nenabled=true\nconcurrency=2")?;
    assert_eq!(disabled.changes(&active).restart, ["modules.auth"]);
    assert_eq!(active.changes(&disabled).restart, ["modules.auth"]);
    assert_eq!(active.changes(&changed).restart, ["modules.auth"]);
    Ok(())
}
