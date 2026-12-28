use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

use super::{forward, template};

#[cfg(test)]
mod tests;

const TARGET: &str = "target/auth-e2e";

fn image(root: &Path) -> io::Result<String> {
    let build = Command::new("docker")
        .current_dir(root)
        .args([
            "build",
            "--quiet",
            "-f",
            "deploy/Caddy.Dockerfile",
            "deploy",
        ])
        .stderr(Stdio::inherit())
        .output()?;
    let id = String::from_utf8_lossy(&build.stdout);
    let id = id.trim();
    if !build.status.success()
        || !id
            .strip_prefix("sha256:")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(io::Error::other("無法建置固定版 Caddy 映像"));
    }
    Ok(id.to_owned())
}

fn run(root: &Path, program: &str, args: &[&str]) -> io::Result<bool> {
    forward(Command::new(program).current_dir(root).args(args))
}

pub(super) fn verify(root: &Path, auth: bool) -> io::Result<bool> {
    let image = image(root)?;
    let script = File::open(root.join("deploy/test-caddy.sh"))?;
    let passed = forward(
        Command::new("docker")
            .current_dir(root)
            .args([
                "run",
                "--rm",
                "-i",
                "--network",
                "none",
                "--entrypoint",
                "sh",
                &image,
                "-es",
            ])
            .stdin(script),
    )?;
    if !passed || !run(root, "sh", &["deploy/test-restart.sh", &image])? {
        return Ok(false);
    }
    if !auth {
        return Ok(true);
    }
    if !run(
        root,
        "cargo",
        &[
            "build",
            "--locked",
            "--target-dir",
            TARGET,
            "-p",
            "ferrumcore-server",
            "--features",
            "auth,openapi,metrics",
        ],
    )? || !standard(root)?
    {
        return Ok(false);
    }
    forward(
        Command::new("cargo")
            .current_dir(root)
            .args([
                "run",
                "--locked",
                "--manifest-path",
                "tests/postgres/Cargo.toml",
                "--target-dir",
                "target/pg-suite",
                "--example",
                "auth_e2e",
            ])
            .env("FERRUM_E2E_IMAGE", image)
            .env("FERRUM_E2E_TARGET", TARGET),
    )
}

fn standard(root: &Path) -> io::Result<bool> {
    let parent = root.join("target").canonicalize()?;
    let name = format!("auth-e2e-standard-{}", std::process::id());
    let output = template::snapshot(root, "standard", &parent.join(&name))?;
    let result = build_standard(root, &output);
    if output.canonicalize()? != parent.join(name) {
        return Err(io::Error::other("拒絕移除測試目錄以外的檔案"));
    }
    fs::remove_dir_all(output)?;
    result
}

fn windows_drain(source: &str) -> io::Result<String> {
    let entry = "plan.run(application).await";
    if source.matches(entry).count() != 1 {
        return Err(io::Error::other("無法連接 Windows 測試副本的排空訊號"));
    }
    Ok(source.replace(
        entry,
        r#"plan.run_until(application, async {
            let mut signal = tokio::task::JoinSet::new();
            signal.spawn_blocking(|| {
                let mut byte = [0u8; 1];
                std::io::Read::read_exact(&mut std::io::stdin(), &mut byte)?;
                if byte != *b"D" {
                    return Err(std::io::Error::other("無效的排空訊號"));
                }
                Ok(())
            });
            let wait = std::time::Duration::from_secs(300);
            tokio::time::timeout(wait, signal.join_next())
                .await
                .map_err(|_| std::io::ErrorKind::TimedOut)?
                .ok_or(std::io::ErrorKind::BrokenPipe)?
                .map_err(std::io::Error::other)?
        }).await"#,
    ))
}

fn build_standard(root: &Path, output: &Path) -> io::Result<bool> {
    if cfg!(windows) {
        let path = output.join("src/main.rs");
        let source = fs::read_to_string(&path)?;
        fs::write(path, windows_drain(&source)?)?;
    }
    forward(
        Command::new("cargo")
            .current_dir(root)
            .args([
                "build",
                "--locked",
                "--target-dir",
                TARGET,
                "--features",
                "auth,openapi,metrics",
                "--manifest-path",
            ])
            .arg(output.join("Cargo.toml")),
    )
}
