use super::*;

#[test]
fn preview_contains_only_portable_inputs_and_refuses_to_replace_files() -> io::Result<()> {
    let root = super::super::workspace_root(&std::env::current_dir()?)?;
    let parent = std::env::temp_dir().canonicalize()?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let output = parent.join(format!("ferrum-preview-{}-{nonce}", std::process::id()));
    export(&root, "minimal", &output)?;
    let path = output.canonicalize()?;
    assert_eq!(path.parent(), Some(parent.as_path()));
    assert_eq!(path, output);
    let manifest = fs::read_to_string(output.join("Cargo.toml"))?;
    assert!(manifest.contains("framework/crates/http"));
    assert!(!manifest.contains("../../crates"));
    assert!(output.join("framework/crates/kernel/src/lib.rs").is_file());
    assert!(output.join("tests/cli.rs").is_file());
    assert!(output.join("config/default.toml").is_file());
    assert!(output.join("modules/example/README.md").is_file());
    assert!(output.join("Cargo.lock").is_file());
    assert_portable_packages(&root, &output)?;
    assert_skill_files(&root, "minimal", &output)?;
    assert_cookie_defaults(&output)?;
    assert!(!output.join("deploy").exists());
    assert!(!output.join("target").exists());
    assert!(!output.join("config/local.toml").exists());
    let duplicate = export(&root, "minimal", &output).expect_err("不可覆寫");
    assert_eq!(duplicate.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(output.join("Cargo.toml"))?, manifest);
    fs::remove_dir_all(path)
}

#[test]
fn exported_framework_uses_only_declared_crates() {
    let manifest =
        framework_manifest(include_str!("../../../Cargo.toml"), FRAMEWORK).expect("工作區");
    assert!(manifest.contains("[workspace.package]"));
    assert!(manifest.contains("ferrumcore-kernel = "));
    assert!(!manifest.contains("modules/example"));
    assert!(!manifest.contains("templates/minimal"));
    assert!(!manifest.contains("ferrumcore-db-postgres = "));
    assert!(framework_manifest("invalid", FRAMEWORK).is_err());
}

#[test]
fn standard_contains_only_the_necessary_migration_and_offline_inputs() -> io::Result<()> {
    let root = super::super::workspace_root(&std::env::current_dir()?)?;
    let parent = std::env::temp_dir().canonicalize()?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let output = parent.join(format!("ferrum-standard-{}-{nonce}", std::process::id()));
    export(&root, "standard", &output)?;
    let path = output.canonicalize()?;
    assert_eq!(path.parent(), Some(parent.as_path()));
    assert_eq!(path, output);
    let manifest = fs::read_to_string(output.join("Cargo.toml"))?;
    assert!(manifest.contains("framework/crates/db-postgres"));
    assert!(!manifest.contains("../../crates"));
    for name in [
        "apps/migrator/src/main.rs",
        "apps/migrator/tests/cli.rs",
        "modules/example/README.md",
        "modules/example/migrations/001_schema.sql",
        "modules/example/migrations/002_greetings.sql",
        "deploy/Caddyfile",
        "config/caddy.toml.example",
        "framework/crates/db-postgres/sql/history.sql",
        "framework/crates/db-postgres/sql/session.sql",
        "framework/modules/auth/src/postgres.rs",
        "framework/modules/auth/migrations/013_operation_access.sql",
        "framework/modules/auth/migrations/014_retired_tokens.sql",
        "framework/modules/auth/migrations/015_retired_access.sql",
        "framework/modules/auth/migrations/016_login_decoys.sql",
        "framework/modules/auth/migrations/017_login_decoy_constraints.sql",
        "framework/modules/auth/migrations/018_login_decoy_access.sql",
        "framework/modules/auth/Cargo.toml",
        "framework/crates/openapi/src/lib.rs",
        "framework/crates/metrics/src/lib.rs",
        "framework/crates/jwt/examples/public.json",
        "framework/crates/migration/src/lib.rs",
        ".cargo/config.toml",
    ] {
        assert!(output.join(name).is_file(), "{name}");
    }
    assert_portable_packages(&root, &output)?;
    assert_skill_files(&root, "standard", &output)?;
    assert_cookie_defaults(&output)?;
    assert_deployment_files(&root, &output)?;
    assert_auth_files(&root, &output)?;
    let cache = "crates/db-postgres/.sqlx";
    assert_eq!(
        fs::read_dir(output.join("framework").join(cache))?.count(),
        fs::read_dir(root.join(cache))?.count()
    );
    for name in [
        "target",
        ".env",
        "config/local.toml",
        "tests/postgres",
        "framework/target",
    ] {
        assert!(!output.join(name).exists());
    }
    let package = std::process::Command::new(env!("CARGO"))
        .current_dir(output.join("framework/crates/db-postgres"))
        .args(["package", "--offline", "--list", "--exclude-lockfile"])
        .output()?;
    let contents = String::from_utf8(package.stdout)
        .map_err(io::Error::other)?
        .replace('\\', "/");
    fs::remove_dir_all(path)?;
    assert!(
        package.status.success(),
        "{}",
        String::from_utf8_lossy(&package.stderr)
    );
    for entry in fs::read_dir(root.join(cache))? {
        let name = format!(".sqlx/{}", entry?.file_name().to_string_lossy());
        assert!(contents.lines().any(|file| file == name), "封裝缺少 {name}");
    }
    Ok(())
}

#[test]
fn existing_destinations_and_source_directories_are_protected() -> io::Result<()> {
    let root = super::super::workspace_root(&std::env::current_dir()?)?;
    assert!(export(&root, "invalid", &root).is_err());
    assert!(export(&root, "minimal", &root).is_err());
    assert!(new_directory(&root, &root.join("templates/minimal/output")).is_err());
    Ok(())
}

fn assert_portable_packages(root: &Path, output: &Path) -> io::Result<()> {
    for directory in fs::read_dir(output.join("framework/crates"))? {
        let path = directory?.path();
        let relative = path
            .strip_prefix(output.join("framework"))
            .map_err(io::Error::other)?;
        for name in ["Cargo.toml", "README.md", "LICENSE-MIT", "LICENSE-APACHE"] {
            assert_eq!(
                fs::read(root.join(relative).join(name))?,
                fs::read(path.join(name))?,
                "{relative:?} {name}"
            );
        }
    }
    Ok(())
}

fn assert_skill_files(root: &Path, template: &str, output: &Path) -> io::Result<()> {
    assert_eq!(
        fs::read(root.join("templates").join(template).join("AGENTS.md"))?,
        fs::read(output.join("AGENTS.md"))?,
        "{template} AGENTS.md"
    );
    for name in [
        ".agents/skills/ferrumcore-dev/SKILL.md",
        ".agents/skills/ferrumcore-dev/references/module-and-http.md",
        ".agents/skills/ferrumcore-dev/references/database-and-migration.md",
        ".agents/skills/ferrumcore-dev/references/security-and-pitfalls.md",
    ] {
        assert_eq!(
            fs::read(root.join(name))?,
            fs::read(output.join(name))?,
            "{name}"
        );
    }
    Ok(())
}

fn assert_cookie_defaults(output: &Path) -> io::Result<()> {
    let defaults = fs::read_to_string(output.join("config/default.toml"))?;
    for value in [
        "cookies_enabled = false",
        "cookie_same_site = \"strict\"",
        "allow_credentials = false",
    ] {
        assert!(defaults.lines().any(|line| line == value), "{value}");
    }
    assert!(defaults.contains("[modules.auth]\nenabled = false"));
    assert!(defaults.contains("per_ip_capacity = 16384"));
    assert!(defaults.contains("preflight_burst = 128"));
    assert!(output.join("framework/crates/config/README.md").is_file());
    assert!(
        output
            .join("framework/crates/http/src/admission/limit.rs")
            .is_file()
    );
    assert!(output.join("framework/crates/http/README.md").is_file());
    assert!(output.join("framework/crates/http/src/cookie.rs").is_file());
    Ok(())
}

fn assert_deployment_files(root: &Path, output: &Path) -> io::Result<()> {
    for name in [
        "deploy/redis-quota.cjs",
        "deploy/Caddyfile",
        "deploy/Caddy.Dockerfile",
        "deploy/test-caddy.sh",
        "deploy/compose.restart.yaml",
        "deploy/test-restart.sh",
        "config/caddy.toml.example",
    ] {
        assert_eq!(
            fs::read(root.join(name))?,
            fs::read(output.join(name))?,
            "{name}"
        );
    }
    Ok(())
}

fn assert_auth_files(root: &Path, output: &Path) -> io::Result<()> {
    let manifest = fs::read_to_string(output.join("Cargo.toml"))?;
    assert!(manifest.contains("framework/modules/auth"));
    assert!(
        output
            .join("framework/modules/auth/src/http/endpoints.rs")
            .is_file()
    );
    for directory in ["modules/auth/.sqlx", "modules/auth/migrations"] {
        for entry in fs::read_dir(root.join(directory))? {
            let entry = entry?;
            let copy = output
                .join("framework")
                .join(directory)
                .join(entry.file_name());
            assert_eq!(fs::read(entry.path())?, fs::read(copy)?);
        }
    }
    Ok(())
}
