use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

#[cfg(test)]
mod tests;

const FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/config.toml",
    "config/default.toml",
    "crates/jwt/examples/public.json",
];
const TREES: &[&str] = &[
    "crates",
    "modules",
    "apps",
    "xtask",
    "tests/postgres",
    ".github/scripts",
    "deploy",
    ".sqlx",
];

fn selected(name: &str) -> bool {
    if FILES.contains(&name) {
        return true;
    }
    if !TREES.iter().any(|dir| {
        name.strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
    }) {
        return false;
    }
    let Some((dir, file)) = name.rsplit_once('/') else {
        return false;
    };
    matches!(file, "Cargo.toml" | "Cargo.lock")
        || matches!(name, "deploy/Caddyfile" | "deploy/Caddy.Dockerfile")
        || [".rs", ".sql", ".cjs"]
            .iter()
            .any(|extension| file.ends_with(extension))
        || (dir.rsplit('/').next() == Some(".sqlx")
            && file.starts_with("query-")
            && file.ends_with(".json"))
}

fn valid_path(name: &str) -> bool {
    name.split('/').all(|part| {
        !matches!(part, "" | "." | ".." | "target" | ".git")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    })
}

fn names(data: &str) -> io::Result<Vec<&str>> {
    let mut files: Vec<_> = data
        .split_terminator('\0')
        .filter(|name| selected(name))
        .collect();
    files.sort_unstable();
    if files.iter().any(|name| !valid_path(name))
        || files.windows(2).any(|pair| pair.first() == pair.last())
        || FILES.iter().any(|name| !files.contains(name))
    {
        return Err(io::Error::other("量測來源缺漏、路徑錯誤或重複"));
    }
    Ok(files)
}

pub(super) fn fingerprint(root: &Path) -> io::Result<String> {
    let list = Command::new("git")
        .current_dir(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
        ])
        .args(FILES)
        .args(TREES)
        .output()?;
    if !list.status.success() {
        return Err(io::Error::other("無法列出量測版本"));
    }
    let data = std::str::from_utf8(&list.stdout).map_err(io::Error::other)?;
    let files = names(data)?;
    hash_input(root, |input| write_sources(root, files, input))
}

fn write_sources(root: &Path, files: Vec<&str>, mut input: impl Write) -> io::Result<()> {
    let mut checked = BTreeSet::new();
    for name in files {
        let path = root.join(name);
        for dir in Path::new(name).ancestors().skip(1) {
            if !checked.insert(dir) {
                break;
            }
            if !root.join(dir).symlink_metadata()?.is_dir() {
                return Err(io::Error::other("量測輸入的上層目錄無效"));
            }
        }
        let metadata = path.symlink_metadata()?;
        if !metadata.is_file() || metadata.len() > 4_194_304 {
            return Err(io::Error::other("量測來源無效"));
        }
        write!(input, "{name}\0{}\0", metadata.len())?;
        let mut file = std::io::Read::take(fs::File::open(path)?, metadata.len() + 1);
        if io::copy(&mut file, &mut input)? != metadata.len() {
            return Err(io::Error::other("量測來源大小改變"));
        }
    }
    Ok(())
}

fn digest(output: Output) -> io::Result<String> {
    let hash = std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .trim();
    if !output.status.success()
        || !matches!(hash.len(), 40 | 64)
        || !hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(io::Error::other("量測版本識別失敗"));
    }
    Ok(hash.to_owned())
}

fn hash_input(
    root: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<String> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
        .and_then(|mut stream| write(&mut stream));
    let output = child.wait_with_output()?;
    sent?;
    digest(output)
}

pub(super) fn executable(root: &Path, binary: &Path) -> io::Result<String> {
    digest(
        Command::new("git")
            .current_dir(root)
            .args(["hash-object", "--no-filters", "--"])
            .arg(binary)
            .output()?,
    )
}

fn build_override(key: &str) -> bool {
    matches!(
        key,
        "RUSTFLAGS"
            | "CARGO_ENCODED_RUSTFLAGS"
            | "CARGO_BUILD_RUSTFLAGS"
            | "RUSTC"
            | "RUSTC_WRAPPER"
            | "RUSTC_WORKSPACE_WRAPPER"
            | "CARGO_BUILD_TARGET"
            | "CARGO_BUILD_RUSTC"
            | "CARGO_BUILD_RUSTC_WRAPPER"
            | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
    ) || key.starts_with("CARGO_PROFILE_RELEASE_")
        || (key.starts_with("CARGO_TARGET_")
            && (key.ends_with("_RUSTFLAGS") || key.ends_with("_LINKER")))
}

pub(super) fn overrides(root: &Path) -> io::Result<String> {
    let mut entries: Vec<_> = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_str()?.to_ascii_uppercase();
            build_override(&key).then_some((key, value))
        })
        .collect();
    entries.sort_unstable();
    hash_input(root, |stream| {
        for (name, value) in entries {
            let raw = value.as_encoded_bytes();
            write!(stream, "{name}\0{}\0", raw.len())?;
            stream.write_all(raw)?;
        }
        Ok(())
    })
}
