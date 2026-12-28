use std::{error::Error, fmt};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};
use ferrum_kernel::{CapabilityId, ModuleId};

#[cfg(test)]
mod tests;

/// 需要生命週期協調者記錄的操作階段。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// 建立尚未接單的資源。
    Prepare,
    /// 等待舊工作完成。
    Drain,
    /// 停止實例並釋放資源。
    Stop,
}

/// 登錄、依賴解析與執行期錯誤。來源鏈不會進入顯示或除錯文字。
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum RuntimeError {
    /// 重複登錄的識別碼。
    #[error("模組 {0} 重複登錄")]
    Duplicate(ModuleId),
    /// 啟用了未編入的模組。
    #[error("尚未編入模組 {0}，請檢查編譯功能")]
    MissingModule(ModuleId),
    /// 缺少必要能力。
    #[error("模組 {0} 缺少能力 {1}")]
    Missing(ModuleId, CapabilityId),
    /// 有提供者，但沒有相容的契約版本。
    #[error("模組 {0} 找不到相容版本的能力 {1}")]
    Incompatible(ModuleId, CapabilityId),
    /// 存在多個相容提供者，應用未指定選擇。
    #[error("模組 {0} 的能力 {1} 有多個相容提供者，須明確選擇 {2:?}")]
    Ambiguous(ModuleId, CapabilityId, Vec<ModuleId>),
    /// 指定的綁定重複、未宣告、被停用或不相容。
    #[error("模組 {0} 的能力 {1} 綁定無效")]
    InvalidBinding(ModuleId, CapabilityId),
    /// 相依路徑首尾相同，無法確定啟動順序。
    #[error("模組循環相依 {0:?}")]
    Cycle(Vec<ModuleId>),
    /// 模組、能力、共存實例或期限預算不合法。
    #[error("超出執行環境的資源預算")]
    Capacity,
    /// 已處理過相同或更新的候選。
    #[error("候選版本已過時")]
    Stale,
    /// 上次清理尚未完成。
    #[error("須先完成舊資源回收")]
    PendingCleanup,
    /// 服務未啟動或已停止接收工作。
    #[error("服務尚未就緒或已關閉")]
    Closed,
    /// 世代控制資料無法安全取得。
    #[error("無法確認目前執行狀態")]
    InvalidState,
    /// 無法在指定上限內取得穩定、無連結的受控一般檔案。
    #[error("受控檔案無法安全讀取")]
    InvalidSource,
    /// 阻塞工作已交付但完成狀態未明。不可未查證就重播。
    #[error("阻塞工作結果尚未確認")]
    ResultUnknown,
    /// 指定階段已超時，保留仍需清理的資源。
    #[error("生命週期階段 {0:?} 超過期限，受影響模組 {1:?}")]
    Timeout(Phase, Option<ModuleId>),
    /// 應用提供的生命週期操作失敗。
    #[error("模組 {0} 在 {1:?} 階段失敗")]
    Operation(ModuleId, Phase, #[source] Box<dyn Error + Send + Sync>),
    /// 候選失敗且反向清理尚未完成。
    #[error("候選失敗且回收尚未完成")]
    Rollback(#[source] Box<RuntimeError>, Box<RuntimeError>),
}

impl fmt::Debug for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FerrumError for RuntimeError {
    fn metadata(&self) -> ErrorMetadata {
        use ErrorCategory::*;
        let (code, kind) = match self {
            Self::Duplicate(_) => (error_code!("runtime.module.duplicate"), Conflict),
            Self::MissingModule(_) => (error_code!("runtime.module.not_compiled"), Configuration),
            Self::Missing(..) => (
                error_code!("runtime.module.dependency_missing"),
                Configuration,
            ),
            Self::Incompatible(..) => (error_code!("runtime.module.incompatible"), Configuration),
            Self::Ambiguous(..) => (error_code!("runtime.module.ambiguous"), Configuration),
            Self::InvalidBinding(..) => {
                (error_code!("runtime.module.invalid_binding"), Configuration)
            }
            Self::Cycle(_) => (error_code!("runtime.module.cycle"), Configuration),
            Self::Capacity => (error_code!("runtime.capacity"), ResourceExhausted),
            Self::Stale => (error_code!("runtime.stale_revision"), Conflict),
            Self::PendingCleanup => (error_code!("runtime.pending_cleanup"), Unavailable),
            Self::Closed => (error_code!("runtime.closed"), Unavailable),
            Self::InvalidState => (error_code!("runtime.invalid_state"), Internal),
            Self::InvalidSource => (error_code!("runtime.invalid_source"), Configuration),
            Self::ResultUnknown => {
                return ErrorMetadata::new(
                    error_code!("runtime.result_unknown"),
                    ResultUnknown,
                    Retry::VerifyFirst,
                );
            }
            Self::Timeout(..) => (error_code!("runtime.timeout"), Timeout),
            Self::Operation(..) => (error_code!("runtime.operation_failed"), Internal),
            Self::Rollback(..) => (error_code!("runtime.rollback_failed"), Internal),
        };
        ErrorMetadata::new(code, kind, Retry::Never)
    }
}
