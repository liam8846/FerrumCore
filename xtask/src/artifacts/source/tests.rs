use super::*;

#[test]
fn fingerprints_bind_relative_names_lengths_and_exact_bytes() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut captured = Vec::new();
    write_sources(root, vec!["Cargo.toml"], &mut captured)?;
    let manifest = fs::read(root.join("Cargo.toml"))?;
    let mut expected = format!("Cargo.toml\0{}\0", manifest.len()).into_bytes();
    expected.extend(manifest);
    assert_eq!(captured, expected);
    Ok(())
}

#[test]
fn rust_and_isolated_clients_bind_the_same_sources() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("工作區");
    let output = Command::new("node")
        .current_dir(root)
        .args([".github/scripts/linux-sources.cjs", "--fingerprint"])
        .output()?;
    assert_eq!(fingerprint(root)?, digest(output)?);
    let flags = overrides(root)?;
    assert!(matches!(flags.len(), 40 | 64));
    assert_eq!(
        executable(root, &root.join("Cargo.toml"))?,
        hash_input(root, |stream| stream
            .write_all(&fs::read(root.join("Cargo.toml"))?))?
    );
    Ok(())
}

#[test]
fn measurement_inputs_cover_nested_queries_controls_and_clients() -> io::Result<()> {
    let mut list = FILES.join("\0");
    for name in [
        "modules/auth/.sqlx/query-abc.json",
        "crates/db-postgres/.sqlx/query-def.json",
        ".sqlx/query-xyz.json",
        "apps/migrator/src/main.rs",
        ".github/scripts/http-evidence.cjs",
        "tests/postgres/examples/usage.cjs",
        "deploy/Caddyfile",
        "deploy/Caddy.Dockerfile",
        "deploy/redis-quota.cjs",
    ] {
        list.push('\0');
        list.push_str(name);
        assert!(names(&list)?.contains(&name));
    }
    let count = names(&list)?.len();
    for extra in [
        ".env",
        "docs/draft.rs",
        "deploy/private.key",
        "crates/jwt/examples/private.json",
        "config/override.toml",
    ] {
        assert_eq!(names(&format!("{list}\0{extra}"))?.len(), count);
    }
    for invalid in [
        "Cargo.toml",
        "apps/../other.rs",
        "apps/sub/target/a.rs",
        "crates/a\nx.sql",
    ] {
        assert!(names(&format!("{list}\0{invalid}")).is_err());
    }
    assert!(names(&list.replace("config/default.toml", "other.toml")).is_err());
    assert!(names(&list.replace("crates/jwt/examples/public.json", "other.json")).is_err());
    Ok(())
}

#[test]
fn source_entries_must_exist_and_be_regular_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["missing/Cargo.toml", "src"] {
        assert!(write_sources(root, vec![name], io::sink()).is_err());
    }
}

#[test]
fn compile_overrides_exclude_secrets_and_unrelated_process_options() {
    for key in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
        "CARGO_PROFILE_RELEASE_LTO",
        "RUSTC_WRAPPER",
    ] {
        assert!(build_override(key));
    }
    for key in [
        "CARGO_REGISTRY_TOKEN",
        "FERRUM_REDIS_PASSWORD_FILE",
        "CARGO_TARGET_DIR",
        "RUST_LOG",
    ] {
        assert!(!build_override(key));
    }
}

proptest::proptest! {
    #[test]
    fn every_nested_query_is_in_the_measurement_input_set(input in proptest::array::uniform32(proptest::prelude::any::<u8>())) {
        let id = input.iter().map(|value| format!("{value:02x}")).collect::<String>();
        let query=format!("crates/db-postgres/.sqlx/query-{id}.json");
        proptest::prop_assert!(selected(&query) && valid_path(&query));
    }
}
