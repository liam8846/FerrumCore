use std::{error, fmt};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

/// 核心識別與模組描述的驗證錯誤。任何變體均不保存原始輸入。
///
/// ```
/// use ferrum_kernel::{ModuleId, KernelError};
/// assert_eq!("".parse::<ModuleId>(), Err(KernelError::InvalidModuleId));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum KernelError {
    /// 模組名稱不符合單段命名規則。
    InvalidModuleId,
    /// 能力名稱的長度或命名空間不合法。
    InvalidCapabilityId,
    /// 缺少可顯示的模組名稱或說明。
    MissingMetadata,
    /// 同一模組重複宣告提供相同能力。
    DuplicateOffer,
    /// 同一模組對同一能力宣告多個需求。
    DuplicateRequirement,
}

impl fmt::Display for KernelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidModuleId => "模組識別碼格式錯誤",
            Self::InvalidCapabilityId => "能力識別碼格式錯誤",
            Self::MissingMetadata => "缺少模組名稱或說明",
            Self::DuplicateOffer => "重複提供相同能力",
            Self::DuplicateRequirement => "重複宣告相同能力需求",
        })
    }
}

impl error::Error for KernelError {}

impl FerrumError for KernelError {
    fn metadata(&self) -> ErrorMetadata {
        use ErrorCategory::{Conflict, Validation};

        let (code, category) = match self {
            Self::InvalidModuleId => (error_code!("kernel.invalid_module_id"), Validation),
            Self::InvalidCapabilityId => (error_code!("kernel.invalid_capability_id"), Validation),
            Self::MissingMetadata => (error_code!("kernel.missing_metadata"), Validation),
            Self::DuplicateOffer => (error_code!("kernel.duplicate_offer"), Conflict),
            Self::DuplicateRequirement => (error_code!("kernel.duplicate_requirement"), Conflict),
        };
        ErrorMetadata::new(code, category, Retry::Never)
    }
}
