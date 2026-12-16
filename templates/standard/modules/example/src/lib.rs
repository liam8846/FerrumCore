//! 範例模組的公開操作只接受已通過本身語意檢查的名稱，不依賴傳輸或資料庫。
//!
//! ```
//! assert!(ferrum_module_example::greet("小明").is_ok());
//! ```
#![forbid(unsafe_code)]

use ferrum_error::error_code;
use ferrum_kernel::{KernelError, ModuleDescriptor, Version};
use ferrum_validation::ValidationErrors;

#[cfg(test)]
mod tests;

/// 範例模組的選配自訂設定，對應 `[modules.example]` 區段。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExampleConfig {
    greeting_prefix: Option<String>,
}

impl ExampleConfig {
    /// 驗證並建立範例模組設定。問候前綴不可為空白、包含控制字元或超過 32 個字元。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_validation::ValidationErrors> {
    /// let cfg = ferrum_module_example::ExampleConfig::new(Some("哈囉".into()))?;
    /// assert_eq!(cfg.greeting_prefix(), Some("哈囉"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(greeting_prefix: Option<String>) -> Result<Self, ValidationErrors> {
        if let Some(prefix) = &greeting_prefix {
            validate_prefix(prefix)?;
        }
        Ok(Self { greeting_prefix })
    }

    /// 取得已驗證的自訂問候前綴。
    pub fn greeting_prefix(&self) -> Option<&str> {
        self.greeting_prefix.as_deref()
    }
}

/// 選配的結構示範，由獨立遷移工作負責。基礎問候操作沒有資料庫相依性。
///
/// ```
/// # fn main() -> Result<(),ferrum_migration::MigrationError>{
/// assert_eq!(ferrum_module_example::migrations()?.ordered().len(),2);
/// # Ok(())}
/// ```
#[cfg(feature = "migration")]
pub fn migrations() -> Result<ferrum_migration::Plan, ferrum_migration::MigrationError> {
    use ferrum_migration::{Migration, Plan, Revision};
    let schema = Revision::new("example", 1)?;
    Plan::new([
        Migration::new(
            schema.clone(),
            include_str!("../migrations/001_schema.sql"),
            [],
        )?,
        Migration::new(
            Revision::new("example", 2)?,
            include_str!("../migrations/002_greetings.sql"),
            [schema],
        )?,
    ])
}

/// 回傳可在啟動前檢查的模組描述。識別碼或中繼資料無效時拒絕。
///
/// ```
/// # fn main() -> Result<(), ferrum_kernel::KernelError> {
/// assert_eq!(ferrum_module_example::descriptor()?.id().as_str(), "example");
/// # Ok(())
/// # }
/// ```
pub fn descriptor() -> Result<ModuleDescriptor, KernelError> {
    ModuleDescriptor::new(
        "example".parse()?,
        "問候範例",
        Version::new(0, 1, 0),
        "示範無外部服務的模組",
    )
}

/// 產生問候文字。名稱須為 1 至 64 個文數字，可使用單一空格分隔單詞。
///
/// ```
/// # fn main() -> Result<(), ferrum_validation::ValidationErrors> {
/// assert_eq!(ferrum_module_example::greet("小明")?, "你好，小明！");
/// assert!(ferrum_module_example::greet(" ").is_err());
/// # Ok(())
/// # }
/// ```
pub fn greet(name: &str) -> Result<String, ValidationErrors> {
    greet_with(None, name)
}

/// 使用自訂選配前綴產生問候文字。未指定前綴時預設使用「你好」。
pub fn greet_with(prefix: Option<&str>, name: &str) -> Result<String, ValidationErrors> {
    if let Some(prefix) = prefix {
        validate_prefix(prefix)?;
    }
    if name.len() > 256
        || name.chars().count() > 64
        || !name
            .split(' ')
            .all(|word| !word.is_empty() && word.chars().all(char::is_alphanumeric))
    {
        return Err(ValidationErrors::new(
            "name",
            error_code!("example.invalid_name"),
        ));
    }
    let leader = prefix.unwrap_or("你好");
    Ok(format!("{leader}，{name}！"))
}

fn validate_prefix(prefix: &str) -> Result<(), ValidationErrors> {
    if prefix.is_empty()
        || prefix.chars().count() > 32
        || prefix.trim().is_empty()
        || prefix.chars().any(char::is_control)
    {
        return Err(ValidationErrors::new(
            "greeting_prefix",
            error_code!("example.invalid_prefix"),
        ));
    }
    Ok(())
}
