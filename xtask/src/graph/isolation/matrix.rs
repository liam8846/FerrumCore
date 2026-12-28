use super::*;
use serde_json::Value;
use std::process::Command;

const SAFETY: &[&str] = &[
    "redis", "jwt", "http2", "http", "auth", "openapi", "postgres",
];
const FACADE_WIDTH: usize = 16;
type Choice = (&'static str, &'static [Dependencies]);

fn singles(cases: &[Case]) -> Vec<Choice> {
    let mut items: Vec<_> = cases
        .iter()
        .filter_map(|&(name, deps)| {
            name.filter(|value| !value.is_empty() && !value.contains(','))
                .map(|name| (name, deps))
        })
        .collect();
    if cases == APPLICATION {
        items.push(("example", &[HTTP, EXAMPLE]));
    }
    items
}

fn subset(items: &[Choice], mask: usize) -> (String, Vec<Dependencies>) {
    let mut names = Vec::new();
    let mut expected = Vec::new();
    for (bit, &(name, groups)) in items.iter().enumerate() {
        if mask & (1 << bit) != 0 {
            names.push(name);
            expected.extend_from_slice(groups);
        }
    }
    (names.join(","), expected)
}

pub(super) fn combinations(cases: &[Case]) -> Vec<(String, Vec<Dependencies>)> {
    let items = singles(cases);
    let mut sets = Vec::new();
    for mask in 1usize..(1 << items.len()) {
        let count = mask.count_ones() as usize;
        if count < 2 {
            continue;
        }
        if cases == FACADE
            && count > 2
            && count + 1 < items.len()
            && items
                .iter()
                .enumerate()
                .any(|(bit, (name, _))| mask & (1 << bit) != 0 && !SAFETY.contains(name))
        {
            continue;
        }
        sets.push(subset(&items, mask));
    }
    sets
}

pub(super) fn declarations(root: &Path, manifest: &str) -> io::Result<Value> {
    let result = Command::new("cargo")
        .current_dir(root)
        .args([
            "metadata",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
            manifest,
        ])
        .output()?;
    if !result.status.success() {
        io::stderr().write_all(&result.stderr)?;
        return Err(io::Error::other(format!("無法列出 {manifest} 功能")));
    }
    serde_json::from_slice(&result.stdout).map_err(io::Error::other)
}

pub(super) fn declared<'a>(metadata: &'a Value, package: &str) -> io::Result<&'a Value> {
    metadata
        .get("packages")
        .and_then(Value::as_array)
        .and_then(|packages| {
            packages
                .iter()
                .find(|pkg| pkg.get("name").and_then(Value::as_str) == Some(package))
        })
        .ok_or_else(|| io::Error::other(format!("缺少套件 {package}")))
}

fn verify_names(metadata: &Value, name: &str, cases: &[Case]) -> io::Result<()> {
    let package = declared(metadata, name)?;
    let features = package
        .get("features")
        .and_then(Value::as_object)
        .ok_or(io::ErrorKind::InvalidData)?;
    let actual = features.keys().map(String::as_str).collect::<BTreeSet<_>>();
    let mut required = singles(cases)
        .into_iter()
        .map(|(key, _)| key)
        .collect::<BTreeSet<_>>();
    required.insert("default");
    if actual != required
        || !features
            .get("default")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        return Err(io::Error::other(format!(
            "FC-DEP-007 {name} 功能或預設值與矩陣不符"
        )));
    }
    Ok(())
}

pub(super) fn inventory(root: &Path) -> io::Result<()> {
    let metadata = declarations(root, "Cargo.toml")?;
    for (name, cases) in [
        ("ferrumcore", FACADE),
        ("ferrumcore-module-auth", MODULE),
        ("ferrumcore-module-example", EXAMPLE_CASES),
        ("ferrumcore-metrics", METRIC_CASES),
        ("ferrumcore-server", APPLICATION),
        ("ferrumcore-http", HTTP_ONLY),
        ("ferrumcore-runtime", LIFECYCLE),
        ("ferrumcore-redis", REDIS_CASES),
        ("ferrumcore-jwt", VERIFIER),
    ] {
        verify_names(&metadata, name, cases)?;
    }
    for (manifest, name, cases) in [
        ("templates/minimal/Cargo.toml", "ferrumcore-minimal", BASIC),
        (
            "templates/standard/Cargo.toml",
            "ferrumcore-standard",
            APPLICATION,
        ),
    ] {
        verify_names(&declarations(root, manifest)?, name, cases)?;
    }
    Ok(())
}

pub(super) fn platforms(root: &Path) -> io::Result<usize> {
    let mut checked = 0;
    for (target, unix) in [
        ("x86_64-unknown-linux-gnu", true),
        ("aarch64-unknown-linux-gnu", true),
        ("x86_64-pc-windows-msvc", false),
    ] {
        for (package, features, controlled) in [
            ("ferrumcore-runtime", "", false),
            ("ferrumcore-runtime", "controlled-files", true),
            ("ferrumcore", "jwt", true),
            ("ferrumcore", "redis", true),
            ("ferrumcore-server", "auth,redis,jwt,http2", true),
        ] {
            let graph = tree(root, "Cargo.toml", Some(package), Some(features), target)?;
            let parsed = validate(&graph, false)?;
            let present = |name: &str, flag: &str| {
                parsed.features.get(name).is_some_and(|s| s.contains(flag))
            };
            if present("ferrumcore-runtime", "controlled-files") != controlled
                || present("rustix", "fs") != (unix && controlled)
                || FILES
                    .iter()
                    .any(|name| parsed.names.contains(name) != (unix && controlled))
            {
                return Err(io::Error::other(format!(
                    "FC-DEP-008 {target} {package}/{features} 受控檔案相依不符"
                )));
            }
            checked += 1;
        }
    }
    Ok(checked)
}

pub(in crate::graph) fn exhaustive(root: &Path) -> io::Result<bool> {
    verify_names(&declarations(root, "Cargo.toml")?, "ferrumcore", FACADE)?;
    let items = singles(FACADE);
    if items.len() != FACADE_WIDTH {
        return Err(io::Error::other("統一入口功能總數與完整矩陣不符"));
    }
    let total = 1usize << FACADE_WIDTH;
    let mut failed = 0;
    let sets = (0..total).map(|mask| subset(&items, mask)).collect();
    let groups = groups::partition(root, "Cargo.toml", "ferrumcore", sets)?;
    let mut end = 0;
    for chunk in groups.chunks(256) {
        failed += check_subsets(root, "Cargo.toml", "ferrumcore", chunk)?;
        end += chunk.iter().map(groups::Group::len).sum::<usize>();
        writeln!(
            io::stderr(),
            "統一入口功能組合 {end}/{total}，累計失敗 {failed} 組"
        )?;
        if failed != 0 {
            return Ok(false);
        }
    }
    Ok(end == total)
}

#[cfg(test)]
mod tests;
