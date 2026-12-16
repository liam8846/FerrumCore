use std::{error::Error, fmt};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

#[cfg(test)]
mod tests;

/// 不含外部輸入的失敗類別。
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Issue {
    /// TOML 結構、重複鍵或未知欄位錯誤。
    #[error("格式、欄位或資料型別無效")]
    InvalidDocument,
    /// 覆寫欄位不在來源的權限範圍。
    #[error("此來源不得覆寫該欄位")]
    ForbiddenSource,
    /// 無法確定同等優先順序的唯一輸入。
    #[error("相同優先順序的來源重複")]
    DuplicateSource,
    /// 資料量、鍵數或模組數超過限制。
    #[error("設定容量超出上限")]
    Capacity,
    /// 來源內容可讀，但數值或單位不符合契約。
    #[error("設定值不符合格式或範圍")]
    InvalidValue,
    /// 設定格式與本版本不相容。
    #[error("只接受版本一的設定格式")]
    UnsupportedVersion,
    /// 讀取設定來源失敗。
    #[error("無法完整讀取設定來源")]
    Unreadable,
}

/// 只顯示已知欄位和原因。原始解析錯誤僅供受信任的內部診斷使用。
#[derive(thiserror::Error)]
#[error("{field} 的設定錯誤，{issue}")]
pub struct ConfigError {
    field: &'static str,
    issue: Issue,
    #[source]
    cause: Option<Box<dyn Error + Send + Sync>>,
}

impl ConfigError {
    pub(crate) fn new(field: &'static str, issue: Issue) -> Self {
        Self {
            field,
            issue,
            cause: None,
        }
    }

    pub(crate) fn with(mut self, cause: impl Error + Send + Sync + 'static) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    /// 僅回傳契約中的安全路徑，根節點為 `$`。
    pub fn field(&self) -> &'static str {
        self.field
    }

    /// 供呼叫端決策使用的失敗類別。
    pub fn issue(&self) -> Issue {
        self.issue
    }
}

impl fmt::Debug for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigError")
            .field("field", &self.field)
            .field("issue", &self.issue)
            .finish_non_exhaustive()
    }
}

impl FerrumError for ConfigError {
    fn metadata(&self) -> ErrorMetadata {
        let code = match self.issue {
            Issue::InvalidDocument => error_code!("config.invalid_document"),
            Issue::ForbiddenSource => error_code!("config.forbidden_source"),
            Issue::DuplicateSource => error_code!("config.duplicate_source"),
            Issue::Capacity => error_code!("config.capacity"),
            Issue::InvalidValue => error_code!("config.invalid_value"),
            Issue::UnsupportedVersion => error_code!("config.unsupported_version"),
            Issue::Unreadable => error_code!("config.unreadable"),
        };
        ErrorMetadata::new(code, ErrorCategory::Configuration, Retry::Never)
    }
}
