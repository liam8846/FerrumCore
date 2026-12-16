use std::fs;
use std::io::{self, Write};
use std::path::Path;

#[cfg(test)]
mod tests;

pub(super) fn create(root: &Path, name: &str) -> io::Result<()> {
    if !valid_module_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "模組名稱須為 2 至 32 字元的小寫英數與單一連字號，且不可為保留名稱",
        ));
    }
    let modules_dir = root.join("modules");
    let target = modules_dir.join(name);
    if target.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "目標模組目錄已存在",
        ));
    }
    let snake = name.replace('-', "_");
    let pascal = to_pascal_case(name);
    fs::create_dir_all(target.join("src"))?;
    fs::write(target.join("Cargo.toml"), cargo_manifest(name, &snake))?;
    fs::write(target.join("README.md"), readme_doc(name, &snake))?;
    fs::write(target.join("src/lib.rs"), lib_source(&snake, &pascal))?;
    fs::write(target.join("src/tests.rs"), tests_source(&snake, &pascal))?;
    print_next_steps(name, &snake)
}

fn valid_module_name(name: &str) -> bool {
    if !(2..=32).contains(&name.len())
        || name.starts_with(|c: char| !c.is_ascii_lowercase())
        || name.ends_with('-')
        || name.contains("--")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return false;
    }
    !matches!(
        name,
        "health" | "http" | "config" | "runtime" | "example" | "server" | "migrator"
    )
}

fn to_pascal_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for part in name.split('-') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

fn cargo_manifest(name: &str, snake: &str) -> String {
    format!(
        "[package]\n\
name = \"ferrumcore-module-{name}\"\n\
description = \"{name} 業務模組\"\n\
version.workspace = true\n\
edition.workspace = true\n\
license.workspace = true\n\
publish = false\n\
\n\
[lib]\n\
name = \"ferrum_module_{snake}\"\n\
\n\
[lints]\n\
workspace = true\n\
\n\
[dependencies]\n\
ferrumcore-error.workspace = true\n\
ferrumcore-kernel.workspace = true\n\
ferrumcore-validation.workspace = true\n\
\n\
[dev-dependencies]\n\
proptest.workspace = true\n"
    )
}

fn readme_doc(name: &str, snake: &str) -> String {
    format!(
        "# {name}\n\n\
不依賴外部傳輸或資料庫的業務模組骨架。\n\n\
## 驗證\n\n\
```text\n\
cargo test --locked -p ferrumcore-module-{name}\n\
```\n\n\
## 啟用設定\n\n\
於 `config/default.toml` 新增：\n\n\
```toml\n\
[modules.{snake}]\n\
enabled = true\n\
```\n"
    )
}

fn lib_source(snake: &str, pascal: &str) -> String {
    format!(
        "//! `{snake}` 業務模組領域契約與純邏輯操作，不依賴傳輸層或資料庫。\n\
#!\n\
//! ```\n\
//! # fn main() -> Result<(), ferrum_kernel::KernelError> {{\n\
//! assert_eq!(ferrum_module_{snake}::descriptor()?.id().as_str(), \"{snake}\");\n\
//! # Ok(())\n\
//! # }}\n\
//! ```\n\
#![forbid(unsafe_code)]\n\
\n\
use ferrum_error::error_code;\n\
use ferrum_kernel::{{KernelError, ModuleDescriptor, Version}};\n\
use ferrum_validation::ValidationErrors;\n\
\n\
#[cfg(test)]\n\
mod tests;\n\
\n\
/// `{snake}` 模組的選配設定，對應 `[modules.{snake}]` 區段。\n\
#[derive(Clone, Debug, Default, Eq, PartialEq)]\n\
pub struct {pascal}Config {{\n\
    enabled: bool,\n\
}}\n\
\n\
impl {pascal}Config {{\n\
    /// 建立已驗證的模組設定。\n\
    pub fn new(enabled: bool) -> Self {{\n\
        Self {{ enabled }}\n\
    }}\n\
\n\
    /// 取得設定啟用旗標。\n\
    pub fn enabled(&self) -> bool {{\n\
        self.enabled\n\
    }}\n\
}}\n\
\n\
/// 回傳可在啟動前檢查的模組描述。\n\
pub fn descriptor() -> Result<ModuleDescriptor, KernelError> {{\n\
    ModuleDescriptor::new(\n\
        \"{snake}\".parse()?,\n\
        \"{pascal} 模組\",\n\
        Version::new(0, 1, 0),\n\
        \"{pascal} 業務領域邏輯\",\n\
    )\n\
}}\n\
\n\
/// 驗證並正規化輸入字串，拒絕空白或超過 64 個字元的值。\n\
///\n\
/// ```\n\
/// # fn main() -> Result<(), ferrum_validation::ValidationErrors> {{\n\
/// assert_eq!(ferrum_module_{snake}::process(\"item-1\")?, \"item-1\");\n\
/// assert!(ferrum_module_{snake}::process(\" \").is_err());\n\
/// # Ok(())\n\
/// # }}\n\
/// ```\n\
pub fn process(input: &str) -> Result<String, ValidationErrors> {{\n\
    let trimmed = input.trim();\n\
    if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {{\n\
        return Err(ValidationErrors::new(\n\
            \"input\",\n\
            error_code!(\"{snake}.invalid_input\"),\n\
        ));\n\
    }}\n\
    Ok(trimmed.to_owned())\n\
}}\n"
    )
}

fn tests_source(snake: &str, pascal: &str) -> String {
    format!(
        "use super::*;\n\
use proptest::prelude::*;\n\
\n\
#[test]\n\
fn descriptor_and_config_follow_module_contract() -> Result<(), KernelError> {{\n\
    let info = descriptor()?;\n\
    assert_eq!(info.id().as_str(), \"{snake}\");\n\
    let cfg = {pascal}Config::new(true);\n\
    assert!(cfg.enabled());\n\
    Ok(())\n\
}}\n\
\n\
#[test]\n\
fn process_rejects_empty_and_control_inputs() {{\n\
    assert_eq!(process(\" ok \").ok().as_deref(), Some(\"ok\"));\n\
    for invalid in [\"\", \"   \", \"a\\nb\", &\"x\".repeat(65)] {{\n\
        assert!(process(invalid).is_err());\n\
    }}\n\
}}\n\
\n\
proptest! {{\n\
    #[test]\n\
    fn valid_ascii_tokens_round_trip(token in \"[a-zA-Z0-9_-]{{1,32}}\") {{\n\
        prop_assert_eq!(process(&token).ok().as_deref(), Some(token.as_str()));\n\
    }}\n\
}}\n"
    )
}

fn print_next_steps(name: &str, snake: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "已建立模組骨架：modules/{name}")?;
    writeln!(out, "後續接線步驟：")?;
    writeln!(
        out,
        "1. 於根目錄 Cargo.toml 的 [workspace].members 與 [workspace.dependencies] 加入 modules/{name}（ferrumcore-module-{name}）。"
    )?;
    writeln!(
        out,
        "2. 於 apps/server（或 templates/standard）加入選配依賴與 feature \"{name}\"，並在 assemble() 註冊路由。"
    )?;
    writeln!(
        out,
        "3. 於 config/default.toml 加入 [modules.{snake}] enabled = true，執行 cargo test --locked -p ferrumcore-module-{name} 驗證。"
    )
}
