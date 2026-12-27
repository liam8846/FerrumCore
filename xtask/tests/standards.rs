//! 工作區、範例、測試與模板的原始碼規範。
#![forbid(unsafe_code)]

#[path = "standards/analysis.rs"]
mod analysis;
#[path = "standards/cognitive.rs"]
mod cognitive;
#[path = "standards/lexical.rs"]
mod lexical;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        let path = item.path();
        if kind.is_dir() && item.file_name() != "target" {
            sources(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            if !kind.is_file() {
                return Err(io::Error::other(format!("不支援的來源 {}", path.display())));
            }
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn owned_rust_sources_follow_standards() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("工作區根目錄");
    let mut files = Vec::new();
    for folder in [
        ".github/scripts",
        "apps",
        "crates",
        "modules",
        "xtask",
        "templates",
        "tests",
    ] {
        sources(&root.join(folder), &mut files)?;
    }
    files.sort();
    assert!(!files.is_empty());
    let mut findings = Vec::new();
    for file in files {
        let source = fs::read_to_string(&file)?;
        let path = file.strip_prefix(root).expect("來源路徑");
        let reports = analysis::audit(&source)
            .map_err(|e| io::Error::other(format!("ERROR {} {e}", path.display())))?;
        for issue in reports {
            findings.push(format!("{}:{} {issue}", path.display(), issue.line));
        }
    }
    assert!(findings.is_empty(), "{}", findings.join("\n"));
    Ok(())
}
