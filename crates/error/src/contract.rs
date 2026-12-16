use std::error::Error;
use std::time::Duration;

use crate::ErrorCode;

#[cfg(test)]
mod tests;

/// 與傳輸層協定無關的失敗原因。新增分類時，未知分類應採保守處理。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ErrorCategory {
    /// 輸入或資料未通過驗證。
    Validation,
    /// 身分驗證失敗。
    Unauthenticated,
    /// 必要權限不足。
    Forbidden,
    /// 請求的資源不存在。
    NotFound,
    /// 目前狀態或資料與操作衝突。
    Conflict,
    /// 超過允許的操作頻率。
    RateLimited,
    /// 資源容量不足。
    ResourceExhausted,
    /// 已超過操作期限，且沒有未明的副作用。
    Timeout,
    /// 已取消操作，且沒有未明的副作用。
    Cancelled,
    /// 必要服務暫時無法使用。
    Unavailable,
    /// 設定無效或缺少必要能力。
    Configuration,
    /// 不支援指定能力或操作。
    Unsupported,
    /// 資料未滿足完整性要求。
    Integrity,
    /// 無法確認操作結果，需先查證副作用。
    ResultUnknown,
    /// 尚未分類的內部錯誤。
    Internal,
}

/// 受操作語意約束的重試提示。任何重播都須另行核對冪等性、期限與次數預算。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum Retry {
    /// 禁止自動重試。
    #[default]
    Never,
    /// 操作本身允許安全重播。
    Safe,
    /// 滿足該操作明訂的前置條件才可重試。
    Conditional,
    /// 至少等待指定時間，等待後仍須檢查剩餘預算。
    AfterDelay(Duration),
    /// 先查證前一次操作結果，再判定是否可重播。
    VerifyFirst,
}

/// 可用於內部決策的錯誤資訊。不包含原始輸入、來源鏈或顯示訊息。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ErrorMetadata {
    code: ErrorCode,
    category: ErrorCategory,
    retry: Retry,
}

impl ErrorMetadata {
    /// 建立分類與重試契約。結果未明時一律要求先查證。
    ///
    /// ```
    /// use ferrum_error::{error_code, ErrorCategory, ErrorMetadata, Retry};
    /// let failure = ErrorMetadata::new(
    ///     error_code!("transfer.result_unknown"), ErrorCategory::ResultUnknown, Retry::Safe,
    /// );
    /// assert_eq!(failure.retry(), Retry::VerifyFirst);
    /// ```
    pub const fn new(code: ErrorCode, category: ErrorCategory, retry: Retry) -> Self {
        let retry = match category {
            ErrorCategory::ResultUnknown => Retry::VerifyFirst,
            _ => retry,
        };
        Self {
            code,
            category,
            retry,
        }
    }

    /// 取得穩定識別碼。
    pub const fn code(self) -> ErrorCode {
        self.code
    }

    /// 取得失敗原因。
    pub const fn category(self) -> ErrorCategory {
        self.category
    }

    /// 取得操作的重試限制，不得直接用於自動重送。
    pub const fn retry(self) -> Retry {
        self.retry
    }
}

/// 供框架統一處理的錯誤契約。具體錯誤仍由各套件擁有。
///
/// 使用 [`Error::source`] 保留底層原因。日誌與公開回應須分開授權欄位。
///
/// ```
/// use ferrum_error::{FerrumError, InvalidErrorCode};
/// let failure: &dyn FerrumError = &InvalidErrorCode;
/// assert_eq!(failure.metadata().code().as_str(), "error.invalid_code");
/// ```
pub trait FerrumError: Error + Send + Sync + 'static {
    /// 回傳此變體固定的語意及操作重試限制。
    fn metadata(&self) -> ErrorMetadata;
}
