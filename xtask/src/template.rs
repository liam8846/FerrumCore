use std::fs;
use std::io::{self, Write};
use std::path::Path;

#[cfg(test)]
mod tests;

const FRAMEWORK: &[&str] = &[
    "error",
    "kernel",
    "validation",
    "config",
    "runtime",
    "observability",
    "health",
    "redis",
    "jwt",
    "http",
];
const STANDARD: &[&str] = &["db", "db-postgres", "migration", "metrics", "openapi"];

const FILES: &[&str] = &[
    "AGENTS.md",
    "Cargo.lock",
    "rust-toolchain.toml",
    "clippy.toml",
    "rustfmt.toml",
    ".gitignore",
    "config/default.toml",
    "modules/example/Cargo.toml",
];

pub(super) fn export(root: &Path, template: &str, destination: &Path) -> io::Result<()> {
    let output = snapshot(root, template, destination)?;
    writeln!(
        io::stdout(),
        "已匯出 {template} 獨立專案至 {}（內含本機框架快照）。",
        output.display()
    )
}

pub(super) fn snapshot(
    root: &Path,
    template: &str,
    destination: &Path,
) -> io::Result<std::path::PathBuf> {
    if !matches!(template, "minimal" | "standard") || destination.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "指定模板名稱及全新目錄",
        ));
    }
    let input = root.join("templates").join(template);
    let manifest = fs::read_to_string(input.join("Cargo.toml"))?;
    let mut components = FRAMEWORK.to_vec();
    if template == "standard" {
        components.extend_from_slice(STANDARD);
    }
    let mut workspace =
        framework_manifest(&fs::read_to_string(root.join("Cargo.toml"))?, &components)?;
    if template == "standard" {
        workspace = workspace.replace(
            r#"members = ["crates/*"]"#,
            r#"members = ["crates/*", "modules/auth"]"#,
        );
    }
    let output = new_directory(root, destination)?;
    let relocated = manifest
        .replace(r#"path = "../../crates/"#, r#"path = "framework/crates/"#)
        .replace(
            r#"path = "../../modules/auth""#,
            r#"path = "framework/modules/auth""#,
        );
    fs::write(output.join("Cargo.toml"), relocated)?;
    for name in FILES {
        copy_file(&input, &output, name)?;
    }
    for name in ["src", "tests", "modules/example/src"] {
        copy_sources(&input.join(name), &output.join(name))?;
    }
    optional(&input, &output, "README.md")?;
    optional(&input, &output, "modules/example/README.md")?;
    for name in ["LICENSE-MIT", "LICENSE-APACHE"] {
        optional(root, &output, name)?;
    }
    let skill = Path::new(".agents/skills/ferrumcore-dev");
    copy_markdown_tree(&root.join(skill), &output.join(skill))?;
    copy_file(root, &output, "deny.toml")?;
    let framework = output.join("framework");
    fs::create_dir(&framework)?;
    fs::write(framework.join("Cargo.toml"), workspace)?;
    for name in components {
        let path = Path::new("crates").join(name);
        for file in ["Cargo.toml", "README.md", "LICENSE-MIT", "LICENSE-APACHE"] {
            copy_file(root, &framework, path.join(file))?;
        }
        if name == "jwt" {
            copy_file(root, &framework, path.join("examples/jwt_check.rs"))?;
            copy_file(root, &framework, path.join("examples/public.json"))?;
        }
        if name == "redis" {
            copy_file(root, &framework, path.join("examples/redis_check.rs"))?;
        }
        copy_sources(
            &root.join(&path).join("src"),
            &framework.join(&path).join("src"),
        )?;
    }
    if template == "standard" {
        standard(root, &input, &output, &framework)?;
    }
    Ok(output)
}

fn new_directory(root: &Path, destination: &Path) -> io::Result<std::path::PathBuf> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize()?;
    let root = root.canonicalize()?;
    if ["templates", "crates"]
        .iter()
        .any(|path| parent.starts_with(root.join(path)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目的地不可位於範本或框架來源內",
        ));
    }
    let output = parent.join(destination.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    fs::create_dir(&output)?;
    Ok(output)
}

fn standard(root: &Path, input: &Path, output: &Path, framework: &Path) -> io::Result<()> {
    copy_file(root, output, "deploy/redis-quota.cjs")?;
    for name in [
        ".cargo/config.toml",
        "apps/migrator/Cargo.toml",
        "deploy/Caddyfile",
        "deploy/Caddy.Dockerfile",
        "deploy/test-caddy.sh",
        "deploy/compose.restart.yaml",
        "deploy/test-restart.sh",
        "config/caddy.toml.example",
    ] {
        copy_file(input, output, name)?;
    }
    let migrations = Path::new("modules/example/migrations");
    copy_sql_files(&input.join(migrations), &output.join(migrations))?;
    for name in ["apps/migrator/src", "apps/migrator/tests"] {
        copy_sources(&input.join(name), &output.join(name))?;
    }
    for name in [
        "crates/db-postgres/sql/session.sql",
        "crates/db-postgres/sql/history.sql",
    ] {
        copy_file(root, framework, name)?;
    }
    copy_file(root, framework, "modules/auth/Cargo.toml")?;
    optional(root, framework, "modules/auth/README.md")?;
    copy_sources(
        &root.join("modules/auth/src"),
        &framework.join("modules/auth/src"),
    )?;
    copy_sql_files(
        &root.join("modules/auth/migrations"),
        &framework.join("modules/auth/migrations"),
    )?;
    copy_cache(root, framework, Path::new("modules/auth/.sqlx"))?;
    copy_cache(root, framework, Path::new("crates/db-postgres/.sqlx"))
}

fn copy_cache(root: &Path, framework: &Path, cache: &Path) -> io::Result<()> {
    let source = root.join(cache);
    if !source.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut count = 0usize;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let filename = entry.file_name();
        let digest = filename
            .to_str()
            .and_then(|name| name.strip_prefix("query-"))
            .and_then(|name| name.strip_suffix(".json"));
        if !digest.is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        copy_file(root, framework, cache.join(filename))?;
        count += 1;
    }
    if count == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn framework_manifest(root: &str, components: &[&str]) -> io::Result<String> {
    let (_, settings) = root
        .split_once("[workspace.package]")
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut manifest = String::from(
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n\n[workspace.package]",
    );
    for line in settings.lines() {
        if line.starts_with("ferrumcore-")
            && !components
                .iter()
                .any(|name| line.starts_with(&format!("ferrumcore-{name} = ")))
        {
            continue;
        }
        manifest.push_str(line);
        manifest.push('\n');
    }
    Ok(manifest)
}

fn optional(input: &Path, output: &Path, name: &str) -> io::Result<()> {
    if input.join(name).try_exists()? {
        copy_file(input, output, name)?;
    }
    Ok(())
}

fn copy_file(input: &Path, output: &Path, name: impl AsRef<Path>) -> io::Result<()> {
    let from = input.join(name.as_ref());
    if !from.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let to = output.join(name);
    fs::create_dir_all(to.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    fs::copy(from, to)?;
    Ok(())
}

fn copy_sources(input: &Path, output: &Path) -> io::Result<()> {
    if !input.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for entry in fs::read_dir(input)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_sources(&entry.path(), &output.join(entry.file_name()))?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|e| e == "rs") {
            copy_file(input, output, entry.file_name())?;
        } else if kind.is_symlink() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

fn copy_markdown_tree(input: &Path, output: &Path) -> io::Result<()> {
    if !input.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for entry in fs::read_dir(input)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_markdown_tree(&entry.path(), &output.join(entry.file_name()))?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|e| e == "md") {
            copy_file(input, output, entry.file_name())?;
        } else if kind.is_symlink() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

fn copy_sql_files(input: &Path, output: &Path) -> io::Result<()> {
    if !input.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut count = 0usize;
    for entry in fs::read_dir(input)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if !kind.is_file() || entry.path().extension().is_none_or(|e| e != "sql") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        copy_file(input, output, entry.file_name())?;
        count += 1;
    }
    if count == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
