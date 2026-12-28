use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

#[cfg(test)]
mod tests;

const FACADE: &str = "ferrumcore";
const KERNEL: &str = "ferrumcore-kernel";
const ERROR: &str = "ferrumcore-error";
const RUNTIME: &str = "ferrumcore-runtime";
const CONFIG: &str = "ferrumcore-config";
const VALIDATION: &str = "ferrumcore-validation";
const HEALTH: &str = "ferrumcore-health";
const OBSERVABILITY: &str = "ferrumcore-observability";
const HTTP: &str = "ferrumcore-http";
const AUTH: &str = "ferrumcore-module-auth";
const EXAMPLE: &str = "ferrumcore-module-example";
const DB: &str = "ferrumcore-db";
const POSTGRES: &str = "ferrumcore-db-postgres";
const MIGRATION: &str = "ferrumcore-migration";
const METRICS: &str = "ferrumcore-metrics";
const OPENAPI: &str = "ferrumcore-openapi";
const SERVER: &str = "ferrumcore-server";
const HTTP_DEPS: &[&str] = &[
    ERROR,
    KERNEL,
    CONFIG,
    HEALTH,
    OBSERVABILITY,
    RUNTIME,
    VALIDATION,
    "axum",
    "hyper",
    "hyper-util",
    "notify",
    "secrecy",
    "serde",
    "serde_json",
    "thiserror",
    "tokio",
    "tower",
    "tower-http",
];
const OBSERVABILITY_DEPS: &[&str] = &[
    ERROR,
    "getrandom",
    "thiserror",
    "tracing",
    "tracing-subscriber",
    "uuid",
];
const CONFIG_DEPS: &[&str] = &[
    ERROR,
    KERNEL,
    VALIDATION,
    "config",
    "schemars",
    "serde",
    "serde_path_to_error",
    "thiserror",
    "toml",
];
const DERIVE: &[&str] = &[
    "thiserror",
    "thiserror-impl",
    "proc-macro2",
    "quote",
    "syn",
    "unicode-ident",
];

pub(super) fn check(root: &Path) -> io::Result<bool> {
    let mut valid = true;
    for (package, expected) in [
        (FACADE, &[ERROR, KERNEL][..]),
        (KERNEL, &[ERROR][..]),
        (ERROR, &["thiserror"][..]),
        (RUNTIME, &[ERROR, KERNEL, "tokio", "thiserror"][..]),
        (VALIDATION, &[ERROR, "garde", "thiserror"][..]),
        (CONFIG, CONFIG_DEPS),
        (HEALTH, &[ERROR, KERNEL, "thiserror"][..]),
        (AUTH, &[ERROR, KERNEL, "secrecy", "thiserror"][..]),
        (EXAMPLE, &[ERROR, KERNEL, VALIDATION][..]),
        (OBSERVABILITY, OBSERVABILITY_DEPS),
        (HTTP, HTTP_DEPS),
        ("ferrumcore-jwt", &[ERROR, "thiserror"][..]),
        ("ferrumcore-redis", &[ERROR, "thiserror"][..]),
        (DB, &[ERROR, "thiserror"][..]),
        (MIGRATION, &[ERROR, KERNEL, "thiserror", "sha2"][..]),
        (
            POSTGRES,
            &[
                DB,
                ERROR,
                MIGRATION,
                RUNTIME,
                "secrecy",
                "sqlx",
                "thiserror",
                "tokio",
            ][..],
        ),
        (METRICS, &[ERROR, "metrics", "thiserror"][..]),
        (
            OPENAPI,
            &[
                ERROR,
                HTTP,
                "serde",
                "serde_json",
                "thiserror",
                "utoipa",
                "utoipa-axum",
            ][..],
        ),
        (SERVER, &[HTTP, OBSERVABILITY, "tokio"][..]),
    ] {
        let direct = tree(root, package, true)?;
        let resolved = tree(root, package, false)?;
        let report = verify(package, &direct, &resolved, expected)?;
        if let Some(message) = report {
            writeln!(io::stderr(), "{message}")?;
            valid = false;
        }
    }
    Ok(valid)
}

fn tree(root: &Path, package: &str, direct: bool) -> io::Result<String> {
    let mut command = Command::new("cargo");
    command.current_dir(root).args([
        "tree",
        "--locked",
        "--target=all",
        "--prefix=none",
        "--edges=normal,build",
        "--format={p}",
        "--package",
        package,
    ]);
    if direct {
        command.arg("--depth=1");
    }
    let result = command.output()?;
    if !result.status.success() {
        io::stderr().write_all(&result.stderr)?;
        return Err(io::Error::other(format!("無法解析 {package} 依賴樹")));
    }
    String::from_utf8(result.stdout).map_err(io::Error::other)
}

fn dependencies<'a>(package: &str, tree: &'a str) -> io::Result<BTreeSet<&'a str>> {
    let mut lines = tree.lines().map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let name = fields.next();
        let version = fields.next();
        match (name, version) {
            (Some(name), Some(version)) if version.starts_with('v') => Ok(name),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "無法辨識依賴項目",
            )),
        }
    });
    if lines.next().transpose()? != Some(package) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "依賴樹根套件不符",
        ));
    }
    lines.collect()
}

fn verify(
    package: &str,
    direct: &str,
    resolved: &str,
    expected: &[&str],
) -> io::Result<Option<String>> {
    let direct = dependencies(package, direct)?;
    let resolved = dependencies(package, resolved)?;
    let prohibited: Vec<_> = resolved
        .iter()
        .filter(|dep| !permitted(package, dep, expected))
        .collect();
    if direct == expected.iter().copied().collect()
        && prohibited.is_empty()
        && direct.is_subset(&resolved)
    {
        return Ok(None);
    }
    Ok(Some(format!(
        "FC-ARC-001 {package} 的 Cargo.toml 依賴超出核心邊界，直接依賴為 {direct:?}，應為 {expected:?}，請移除禁止項目 {prohibited:?}"
    )))
}

fn permitted(package: &str, dep: &str, expected: &[&str]) -> bool {
    if expected.contains(&dep) || DERIVE.contains(&dep) {
        return true;
    }
    if (dep.starts_with("sqlx-") && package != POSTGRES)
        || matches!(dep, "metrics-exporter-prometheus" | "testcontainers")
    {
        return false;
    }
    match package {
        CONFIG | VALIDATION | EXAMPLE | OBSERVABILITY | MIGRATION | METRICS => {
            !dep.starts_with("ferrumcore")
                && !matches!(
                    dep,
                    "tokio" | "axum" | "sqlx" | "http" | "hyper" | "tower" | "utoipa"
                )
        }
        HTTP => !dep.starts_with("ferrumcore") && !matches!(dep, "sqlx" | "utoipa" | "metrics"),
        POSTGRES => {
            dep == KERNEL
                || (!dep.starts_with("ferrumcore")
                    && !matches!(dep, "axum" | "tower" | "utoipa" | "metrics" | "hyper"))
        }
        OPENAPI | SERVER => {
            HTTP_DEPS.contains(&dep)
                || (!dep.starts_with("ferrumcore")
                    && !matches!(dep, "sqlx" | "metrics")
                    && (package == OPENAPI || !matches!(dep, "utoipa" | "utoipa-axum")))
        }
        AUTH => dep == "zeroize",
        RUNTIME => dep == "pin-project-lite",
        _ => false,
    }
}
