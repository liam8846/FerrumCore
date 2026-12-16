use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

/// 規劃與結構歷史驗證的封閉失敗結果，不包含 SQL 原文。
#[derive(Debug, Clone, Copy, thiserror::Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum MigrationError {
    /// 版本不是正整數或模組名稱無效。
    #[error("遷移識別無效")]
    Invalid,
    /// 超出單批數量、依賴數或檔案限制。
    #[error("遷移超出預算")]
    Capacity,
    /// 不在核准的交易式 SQL 範圍內。
    #[error("不支援的遷移形式")]
    Unsupported,
    /// 同一版本或依賴重複。
    #[error("遷移重複")]
    Duplicate,
    /// 缺少明訂的依賴或前一版。
    #[error("遷移前置版本缺漏")]
    Missing,
    /// 存在循環。
    #[error("遷移依賴成環")]
    Cycle,
    /// 資料庫包含不相容或未知的版本。
    #[error("遷移歷史與計畫不同")]
    History,
    /// 已套用的檔案或前置條件被改動。
    #[error("校驗碼不同")]
    Checksum,
    /// 上次作業未成功，須先核對結果。
    #[error("遷移未完成，須先查證")]
    Unfinished,
}

impl FerrumError for MigrationError {
    fn metadata(&self) -> ErrorMetadata {
        let code = match self {
            Self::Invalid => error_code!("migration.invalid"),
            Self::Capacity => error_code!("migration.capacity"),
            Self::Unsupported => error_code!("migration.unsupported"),
            Self::Duplicate => error_code!("migration.duplicate"),
            Self::Missing => error_code!("migration.missing"),
            Self::Cycle => error_code!("migration.cycle"),
            Self::History => error_code!("migration.history"),
            Self::Checksum => error_code!("migration.checksum"),
            Self::Unfinished => error_code!("migration.unfinished"),
        };
        ErrorMetadata::new(code, ErrorCategory::Configuration, Retry::Never)
    }
}
