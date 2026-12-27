use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

#[cfg(test)]
mod tests;

const CORE: &[&str] = &[
    "ferrumcore",
    "ferrumcore-error",
    "ferrumcore-kernel",
    "ferrumcore-runtime",
];
const INDEPENDENT: &[&str] = &[
    "ferrumcore-config",
    "ferrumcore-db",
    "ferrumcore-db-postgres",
    "ferrumcore-health",
    "ferrumcore-http",
    "ferrumcore-metrics",
    "ferrumcore-migration",
    "ferrumcore-observability",
    "ferrumcore-openapi",
    "ferrumcore-jwt",
    "ferrumcore-redis",
    "ferrumcore-validation",
];
const PRIVATE: &[&str] = &[
    "xtask",
    "ferrumcore-server",
    "ferrumcore-migrator",
    "ferrumcore-module-auth",
    "ferrumcore-module-example",
];
const REPOSITORY: &str = "https://github.com/liam8846/FerrumCore";

type Graph<'a> = BTreeMap<&'a str, BTreeMap<&'a str, &'a str>>;

fn field<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other(format!("缺少必要欄位 {key}")))
}

fn dependencies(package: &Value) -> io::Result<BTreeMap<&str, &str>> {
    let mut edges = BTreeMap::new();
    let deps = package
        .get("dependencies")
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::other("缺少依賴清單"))?;
    for dep in deps {
        if dep.get("kind").and_then(Value::as_str) == Some("dev") {
            continue;
        }
        let name = field(dep, "name")?;
        let local = CORE.contains(&name) || INDEPENDENT.contains(&name);
        if dep.get("path").is_none() && !local && !PRIVATE.contains(&name) {
            continue;
        }
        let req = field(dep, "req")?;
        if !local || req == "*" || dep.get("source").is_some_and(|source| !source.is_null()) {
            return Err(io::Error::other(format!("不允許的套件依賴 {name} {req}")));
        }
        if edges.insert(name, req).is_some_and(|prior| prior != req) {
            return Err(io::Error::other(format!("{name} 的依賴版本要求不一致")));
        }
    }
    Ok(edges)
}

fn order<'a>(graph: &Graph<'a>) -> io::Result<Vec<&'a str>> {
    let mut done = BTreeSet::new();
    let mut result = Vec::new();
    while result.len() < graph.len() {
        let next = graph.iter().find(|(name, deps)| {
            !done.contains(**name) && deps.keys().all(|dep| done.contains(dep))
        });
        let Some((&name, _)) = next else {
            return Err(io::Error::other("套件依賴成環或缺少必要套件"));
        };
        done.insert(name);
        result.push(name);
    }
    Ok(result)
}

fn candidates(packages: &[Value]) -> io::Result<Vec<Value>> {
    let mut graph = Graph::new();
    let mut versions = BTreeMap::new();
    let mut expected: BTreeSet<_> = CORE
        .iter()
        .chain(INDEPENDENT)
        .chain(PRIVATE)
        .copied()
        .collect();
    for package in packages {
        let name = field(package, "name")?;
        if !expected.remove(name) || package.get("publish") != Some(&json!([])) {
            return Err(io::Error::other(format!(
                "未知、重複或已開放發布的成員 {name}"
            )));
        }
        if PRIVATE.contains(&name) {
            continue;
        }
        if field(package, "license")? != "MIT OR Apache-2.0"
            || field(package, "repository")? != REPOSITORY
            || field(package, "description")?.trim().is_empty()
        {
            return Err(io::Error::other(format!("{name} 的發布中繼資料不符")));
        }
        versions.insert(name, field(package, "version")?);
        graph.insert(name, dependencies(package)?);
    }
    if !expected.is_empty()
        || CORE
            .iter()
            .any(|name| versions.get(name) != versions.get("ferrumcore"))
    {
        return Err(io::Error::other("工作區成員不完整或核心版本不同步"));
    }
    let mut result = Vec::new();
    for name in order(&graph)? {
        let version = versions
            .get(name)
            .ok_or_else(|| io::Error::other("缺少版本"))?;
        let group = if CORE.contains(&name) {
            "ferrumcore"
        } else {
            name
        };
        result.push(json!({
            "name": name, "version": version, "proposed_tag": format!("{group}-v{version}"),
            "internal_dependencies": graph.get(name), "approved": false,
            "verification": "pending", "publish": false
        }));
    }
    Ok(result)
}

fn git(root: &Path, args: &[&str]) -> io::Result<String> {
    let output = Command::new("git").current_dir(root).args(args).output()?;
    if !output.status.success() {
        return Err(io::Error::other("無法確認 Git 來源"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn missing_documents(root: &Path, packages: &[Value]) -> io::Result<Vec<String>> {
    let mut missing = Vec::new();
    for package in packages {
        if PRIVATE.contains(&field(package, "name")?) {
            continue;
        }
        let directory = Path::new(field(package, "manifest_path")?)
            .parent()
            .and_then(|path| path.strip_prefix(root).ok())
            .ok_or_else(|| io::Error::other("套件位於工作區之外"))?;
        for file in ["README.md", "LICENSE-MIT", "LICENSE-APACHE"] {
            let path = directory.join(file);
            if !root
                .join(&path)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
            {
                missing.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    missing.sort();
    Ok(missing)
}

pub(super) fn report(root: &Path) -> io::Result<Value> {
    if !git(root, &["rev-parse", "--show-prefix"])?.is_empty() {
        return Err(io::Error::other("工作區與 Git 根目錄不一致"));
    }
    let output = Command::new("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--no-deps",
        ])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("無法讀取 Cargo 工作區"));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::other("缺少工作區成員"))?;
    Ok(json!({
        "mode": "preview", "ready": false, "registry": "crates.io",
        "commit": git(root, &["rev-parse", "HEAD"])?,
        "branch": git(root, &["branch", "--show-current"])?,
        "dirty": !git(root, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty(),
        "excluded": PRIVATE, "packages": candidates(packages)?,
        "missing_documents": missing_documents(root, packages)?
    }))
}
