use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

mod isolation;

pub(super) fn exhaustive(root: &Path) -> io::Result<bool> {
    isolation::exhaustive(root)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) fn check_member(root: &Path) -> io::Result<()> {
    let actual = tree(root, "Cargo.toml", Some("ferrumcore"), Some(""), "all")?;
    let graph = validate(&actual, false)?;
    assert!(graph.names.contains("ferrumcore"));
    assert!(!graph.names.contains(DATABASE));
    Ok(())
}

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
        let graph = tree(root, manifest, None, None, "all")?;
        let packages = validate(&graph, manifest == TESTS)?.names;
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
    let isolated = isolation::check(root)?;
    Ok(passed && isolated)
}

fn tree(
    root: &Path,
    manifest: &str,
    app: Option<&str>,
    features: Option<&str>,
    target: &str,
) -> io::Result<String> {
    let mut command = Command::new("cargo");
    command.current_dir(root).args([
        "tree",
        "--locked",
        "--manifest-path",
        manifest,
        "--target",
        target,
        "--prefix=none",
        "--format={p}|{l}|{f}",
    ]);
    match app {
        Some(name) => command.args(["--package", name, "--edges=normal,build"]),
        None => command.args(["--workspace", "--all-features", "--edges=normal,build,dev"]),
    };
    if let Some(features) = features {
        command.arg("--no-default-features");
        if !features.is_empty() {
            command.args(["--features", features]);
        }
    }
    let result = command.output()?;
    if !result.status.success() {
        io::stderr().write_all(&result.stderr)?;
        return Err(io::Error::other(format!("無法驗證 {manifest}")));
    }
    String::from_utf8(result.stdout).map_err(io::Error::other)
}

#[derive(Debug, Default)]
struct Graph<'a> {
    names: BTreeSet<&'a str>,
    features: BTreeMap<&'a str, BTreeSet<&'a str>>,
    versions: BTreeSet<(&'a str, &'a str)>,
}

fn validate(graph: &str, fixture: bool) -> io::Result<Graph<'_>> {
    let mut packages = Graph::default();
    for line in graph.lines().filter(|line| !line.is_empty()) {
        let line = line.strip_suffix(" (*)").unwrap_or(line);
        let (raw, details) = line.split_once('|').ok_or(io::ErrorKind::InvalidData)?;
        let (declared, features) = details.split_once('|').ok_or(io::ErrorKind::InvalidData)?;
        if features.contains('|') || features.chars().any(char::is_whitespace) {
            return Err(io::ErrorKind::InvalidData.into());
        }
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
        if !approved(name, version, declared, fixture) {
            return Err(io::Error::other(format!(
                "FC-DEP-004 {name} {version} 的授權或版本未經核准"
            )));
        }
        packages.names.insert(name);
        packages.versions.insert((name, version));
        let active = packages.features.entry(name).or_default();
        if !features.is_empty() {
            for feature in features.split(',') {
                if feature.is_empty() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                active.insert(feature);
            }
        }
    }
    if packages.names.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(packages)
}

fn approved(name: &str, version: &str, license: &str, fixture: bool) -> bool {
    match name {
        "rustix" | "linux-raw-sys" => {
            return matches!(
                (name, version),
                ("rustix", "1.1.7") | ("linux-raw-sys", "0.12.1")
            ) && license == "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT";
        }
        "xxhash-rust" => return (version, license) == ("0.8.21", "BSL-1.0"),
        "fiat-crypto" => {
            return (version, license) == ("0.3.0", "MIT OR Apache-2.0 OR BSD-1-Clause");
        }
        "arcstr" => return (version, license) == ("1.2.0", "Apache-2.0 OR MIT OR Zlib"),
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
