use std::num::NonZeroU64;

#[cfg(test)]
mod tests;

/// 一次整體發布的識別碼。同一個執行環境內嚴格遞增，不重用舊值。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GenerationId(NonZeroU64);

impl GenerationId {
    /// 首次發布的世代。
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    /// 取得診斷用的序號。
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// 產生下一個序號。序號耗盡時回傳空值，由協調者拒絕新世代。
    ///
    /// ```
    /// use ferrum_kernel::GenerationId;
    /// assert_eq!(GenerationId::FIRST.next().map(GenerationId::get), Some(2));
    /// ```
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

/// 單一模組實例的生命週期。重新啟用須使用新候選，不能重啟已釋放的實例。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ModuleState {
    /// 已發現可用的描述。
    Discovered,
    /// 識別唯一且完成登錄。
    Registered,
    /// 未啟用，不持有執行資源。
    Disabled,
    /// 設定及相依條件均通過驗證。
    Validated,
    /// 資源已準備完成，尚未接收工作。
    Prepared,
    /// 世代已發布，允許接收工作。
    Active,
    /// 只允許仍可安全執行的部分操作。
    Degraded,
    /// 已停止接單，正等待既有工作完成或交接。
    Draining,
    /// 所有工作均已結束或安全交接。
    Stopped,
    /// 此實例擁有的資源均已釋放。
    Released,
    /// 執行失敗，由擁有者記錄失敗階段及清理進度。
    Failed,
}

impl ModuleState {
    /// 檢查狀態順序。實際轉移前，執行環境另須驗證就緒、排空及清理結果。
    ///
    /// ```
    /// use ferrum_kernel::ModuleState;
    /// assert!(!ModuleState::Registered.permits(ModuleState::Active));
    /// assert!(ModuleState::Prepared.permits(ModuleState::Active));
    /// ```
    pub const fn permits(self, next: Self) -> bool {
        use ModuleState::*;
        matches!(
            (self, next),
            (Discovered, Registered | Failed)
                | (Registered, Disabled | Validated | Failed)
                | (Validated, Prepared | Failed)
                | (Prepared, Active | Stopped | Failed)
                | (Active, Degraded | Draining | Failed)
                | (Degraded, Active | Draining | Failed)
                | (Draining, Stopped | Failed)
                | (Failed, Stopped)
                | (Stopped, Released | Failed)
        )
    }
}
