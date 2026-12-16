use std::{fs, io, path::Path, process::Command};

#[test]
fn pinned_clippy_counts_decisions_and_rejects_above_twenty_five() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("工作區根目錄");
    let driver = Command::new("rustup")
        .args(["which", "clippy-driver"])
        .output()?;
    assert!(driver.status.success(), "缺少固定工具鏈的 Clippy");
    let path = String::from_utf8(driver.stdout).map_err(io::Error::other)?;
    let directory = root
        .join("target")
        .join(format!("complexity-{}", std::process::id()));
    fs::create_dir_all(&directory)?;
    let source = directory.join("boundary.rs");
    for score in [15, 16, 25, 26] {
        let mut code = String::from("pub fn evaluate(value:u32)->u32 {let mut answer=0;\n");
        for n in 1..score {
            code.push_str(&format!("if value == {n} {{answer += 1;}}\n"));
        }
        code.push_str("answer }\n");
        fs::write(&source, code)?;
        let result = Command::new(path.trim())
            .env("CLIPPY_CONF_DIR", root)
            .args([
                "--edition",
                "2024",
                "--crate-type",
                "lib",
                "--emit",
                "metadata",
                "-D",
                "clippy::cognitive_complexity",
                "--out-dir",
            ])
            .arg(&directory)
            .arg(&source)
            .output()?;
        let diagnostics = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.success(), score <= 25, "{diagnostics}");
        if score > 25 {
            assert!(diagnostics.contains("26/25"), "{diagnostics}");
        }
    }
    Ok(())
}
