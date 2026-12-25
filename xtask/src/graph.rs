use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

#[cfg(test)]
mod tests;

const TESTS: &str = "tests/postgres/Cargo.toml";
const DATABASE: &str = "sqlx-postgres";

pub(super) fn check(root: &Path) -> io::Result<bool> {
    let mut passed = true;
    for manifest in [
        "Cargo.toml",
        "templates/minimal/Cargo.toml",
        "templates/standard/Cargo.toml",
        TESTS,
    ] {
        let graph = tree(root, manifest, None, None)?;
        let packages = validate(&graph, manifest == TESTS)?;
        let needs_db = manifest != "templates/minimal/Cargo.toml";
        if packages.contains(DATABASE) != needs_db
            || packages.contains("testcontainers") != (manifest == TESTS)
        {
            writeln!(
                io::stderr(),
                "FC-DEP-002 {manifest} 缺少預期驅動或引入非預期的整合工具"
            )?;
            passed = false;
        }
    }
    for (manifest, package) in [
        ("templates/minimal/Cargo.toml", "ferrumcore-minimal"),
        ("templates/standard/Cargo.toml", "ferrumcore-standard"),
    ] {
        let graph = tree(root, manifest, Some(package), None)?;
        let packages = validate(&graph, false)?;
        for optional in [
            DATABASE,
            "sqlx",
            "metrics",
            "utoipa",
            "ferrumcore-module-auth",
            "ferrumcore-module-example",
            "ferrumcore-migration",
        ] {
            if packages.contains(optional) {
                writeln!(io::stderr(), "FC-DEP-003 {package} 預設組合包含 {optional}")?;
                passed = false;
            }
        }
    }
    Ok(passed && auth_features(root)?)
}

fn auth_features(root: &Path) -> io::Result<bool> {
    for (manifest, name) in [
        ("Cargo.toml", "ferrumcore-server"),
        ("templates/standard/Cargo.toml", "ferrumcore-standard"),
    ] {
        for (features, storage, password, schema) in [
            ("auth-storage", true, false, false),
            ("openapi", false, false, true),
            ("auth-storage,openapi", true, false, true),
            ("auth", true, true, false),
            ("auth,openapi", true, true, true),
        ] {
            let graph = tree(root, manifest, Some(name), Some(features))?;
            let packages = validate(&graph, false)?;
            for (dependency, expected) in [
                ("ferrumcore-module-auth", storage),
                (DATABASE, storage),
                ("argon2", password),
                ("ferrumcore-openapi", schema),
            ] {
                if packages.contains(dependency) != expected {
                    writeln!(
                        io::stderr(),
                        "FC-DEP-005 {name} {features} 的 {dependency} 依賴不符預期"
                    )?;
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

fn tree(
    root: &Path,
    manifest: &str,
    app: Option<&str>,
    features: Option<&str>,
) -> io::Result<String> {
    let mut command = Command::new("cargo");
    command.current_dir(root).args([
        "tree",
        "--locked",
        "--manifest-path",
        manifest,
        "--target=all",
        "--prefix=none",
        "--format={p}|{l}",
    ]);
    match app {
        Some(name) => command.args(["--package", name, "--edges=normal,build"]),
        None => command.args(["--workspace", "--all-features", "--edges=normal,build,dev"]),
    };
    if let Some(features) = features {
        command.args(["--no-default-features", "--features", features]);
    }
    let result = command.output()?;
    if !result.status.success() {
        io::stderr().write_all(&result.stderr)?;
        return Err(io::Error::other(format!("無法驗證 {manifest}")));
    }
    String::from_utf8(result.stdout).map_err(io::Error::other)
}

fn validate(graph: &str, fixture: bool) -> io::Result<BTreeSet<&str>> {
    let mut packages = BTreeSet::new();
    for line in graph.lines().filter(|line| !line.is_empty()) {
        let (raw, license) = line.split_once('|').ok_or(io::ErrorKind::InvalidData)?;
        let mut parts = raw.split_ascii_whitespace();
        let name = parts.next().ok_or(io::ErrorKind::InvalidData)?;
        let version = parts
            .next()
            .and_then(|value| value.strip_prefix('v'))
            .filter(|s| !s.is_empty())
            .ok_or(io::ErrorKind::InvalidData)?;
        if matches!(name, "sqlx-mysql" | "sqlx-sqlite" | "libsqlite3-sys") {
            return Err(io::Error::other(format!(
                "FC-DEP-001 {name} 僅允許鎖定檔解析紀錄，禁止啟用驅動"
            )));
        }
        let declared = license.strip_suffix(" (*)").unwrap_or(license);
        if !approved(name, version, declared, fixture) {
            return Err(io::Error::other(format!(
                "FC-DEP-004 {name} {version} 的授權或版本未經核准"
            )));
        }
        packages.insert(name);
    }
    if packages.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(packages)
}

fn approved(name: &str, version: &str, license: &str, fixture: bool) -> bool {
    match name {
        "notify" => return (version, license) == ("8.2.2", "CC0-1.0"),
        "webpki-roots" => return (version, license) == ("1.0.12", "CDLA-Permissive-2.0"),
        "webpki-root-certs" => {
            return fixture && (version, license) == ("1.0.12", "CDLA-Permissive-2.0");
        }
        "winx" => {
            return fixture && (version, license) == ("0.36.5", "Apache-2.0 WITH LLVM-exception");
        }
        "ring" if version != "0.17.14" => return false,
        "testcontainers" if !fixture || version != "0.29.2" => return false,
        _ => {}
    }
    matches!(
        license,
        "MIT"
            | "Apache-2.0"
            | "Unicode-3.0"
            | "ISC"
            | "BSD-2-Clause"
            | "BSD-3-Clause"
            | "Zlib"
            | "MIT OR Apache-2.0"
            | "Apache-2.0 OR MIT"
            | "Apache-2.0/MIT"
            | "Apache-2.0 / MIT"
            | "MIT/Apache-2.0"
            | "Apache-2.0 AND ISC"
            | "MIT AND BSD-3-Clause"
            | "MIT AND Apache-2.0"
            | "(MIT OR Apache-2.0) AND Unicode-3.0"
            | "Unlicense OR MIT"
            | "Unlicense/MIT"
            | "Apache-2.0 OR BSL-1.0"
            | "Apache-2.0 OR BSL-1.0 OR MIT"
            | "Apache-2.0 OR ISC OR MIT"
            | "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
            | "MIT OR Apache-2.0 OR LGPL-2.1-or-later"
            | "Zlib OR Apache-2.0 OR MIT"
    )
}
