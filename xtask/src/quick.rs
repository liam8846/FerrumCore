use super::*;
use serde_json::Value;
use std::collections::BTreeSet;
use std::ffi::OsString;

#[cfg(test)]
mod tests;

pub(super) fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    let root = workspace_root(&env::current_dir()?)?;
    let data = output(
        &root,
        "cargo",
        &["metadata", "--locked", "--no-deps", "--format-version", "1"],
    )?;
    let metadata: Value = serde_json::from_slice(&data).map_err(io::Error::other)?;
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or(io::ErrorKind::InvalidData)?;
    let names = match args.as_slice() {
        [flag, name] if flag == "-p" && member(packages, name.to_str()) => {
            BTreeSet::from([name.to_string_lossy().into_owned()])
        }
        [flag] if flag == "--affected" => {
            let Some(names) = affected(&root, packages)? else {
                writeln!(io::stderr(), "無法限定影響範圍，執行完整 verify")?;
                return super::run([OsString::from("verify")]);
            };
            names
        }
        _ => {
            writeln!(
                io::stderr(),
                "用法 cargo xtask quick -p <工作區套件> 或 quick --affected"
            )?;
            return Ok(ExitCode::from(2));
        }
    };
    writeln!(io::stderr(), "局部驗證 {names:?}，交付前仍須執行 verify")?;
    let selected = names
        .iter()
        .map(|name| format!("-p {name}"))
        .collect::<Vec<_>>()
        .join(" ");
    let steps = [
        ("quick-format", "cargo fmt --all -- --check".to_owned()),
        (
            "quick-rules",
            "cargo test --locked -p xtask --test standards".to_owned(),
        ),
        (
            "quick-lint",
            format!("cargo clippy --locked {selected} --all-targets --all-features -- -D warnings"),
        ),
        ("quick-default", format!("cargo test --locked {selected}")),
        (
            "quick-features",
            format!("cargo test --locked {selected} --all-features"),
        ),
    ];
    run_steps(
        &steps.each_ref().map(|(name, cmd)| (*name, cmd.as_str())),
        false,
    )
}

fn member(packages: &[Value], name: Option<&str>) -> bool {
    name.is_some_and(|n| {
        !n.is_empty()
            && packages
                .iter()
                .any(|p| p.get("name").and_then(Value::as_str) == Some(n))
    })
}

fn output(root: &Path, program: &str, args: &[&str]) -> io::Result<Vec<u8>> {
    let result = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()?;
    if !result.status.success() {
        return Err(io::Error::other(format!("{program} 無法取得工作區資訊")));
    }
    Ok(result.stdout)
}

fn affected(root: &Path, packages: &[Value]) -> io::Result<Option<BTreeSet<String>>> {
    let mut changed = output(
        root,
        "git",
        &["diff", "--name-only", "--no-renames", "-z", "HEAD", "--"],
    )?;
    changed.extend(output(
        root,
        "git",
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?);
    let Ok(paths) = std::str::from_utf8(&changed) else {
        return Ok(None);
    };
    Ok(select(root, packages, paths))
}

fn select(root: &Path, packages: &[Value], paths: &str) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for path in paths.split_terminator('\0') {
        let file = root.join(path);
        let package = packages.iter().find(|p| {
            p.get("manifest_path")
                .and_then(Value::as_str)
                .and_then(|m| Path::new(m).parent())
                .is_some_and(|dir| file.starts_with(dir.join("src")))
        })?;
        let name = package.get("name")?.as_str()?;
        if matches!(name, "xtask" | "ferrumcore-kernel" | "ferrumcore-error") {
            return None;
        }
        names.insert(name.to_owned());
    }
    if names.is_empty() {
        return None;
    }
    loop {
        let previous = names.len();
        for p in packages {
            if p.get("dependencies")?.as_array()?.iter().any(|d| {
                d.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| names.contains(n))
            }) {
                names.insert(p.get("name")?.as_str()?.to_owned());
            }
        }
        if previous == names.len() {
            return Some(names);
        }
    }
}
