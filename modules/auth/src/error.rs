use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

/// 僅含固定錯誤語意，禁止附加帳號、密碼或儲存內容。
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum AuthError {
    /// 帳號格式不符。
    #[error("帳號格式無效")]
    InvalidName,
    /// 新密碼不符合長度或本機封鎖政策。
    #[error("密碼不符政策")]
    PasswordPolicy,
    /// 未知帳號、密碼不符、停用、冷卻中的錯誤密碼或工作階段無效。
    #[error("認證失敗")]
    Denied,
    /// 登入名稱或工作階段識別已被使用。
    #[error("認證資料衝突")]
    Conflict,
    /// 儲存的密碼紀錄格式或成本不受支援。
    #[error("認證資料無效")]
    InvalidRecord,
    /// 工作容量或封鎖清單設定無效。
    #[error("認證設定無效")]
    Configuration,
    /// 雜湊許可已用盡。
    #[error("認證工作已滿")]
    Busy,
    /// 密碼服務或儲存服務不可用。
    #[error("認證服務不可用")]
    Unavailable,
    /// 截止時間已到、取消或交易結果未明，須先查證。
    #[error("認證操作結果未明")]
    ResultUnknown,
}

impl FerrumError for AuthError {
    fn metadata(&self) -> ErrorMetadata {
        use ErrorCategory as Category;
        let (code, category) = match self {
            Self::InvalidName => (error_code!("auth.invalid_name"), Category::Validation),
            Self::PasswordPolicy => (error_code!("auth.password_policy"), Category::Validation),
            Self::Denied => (error_code!("auth.denied"), Category::Unauthenticated),
            Self::Conflict => (error_code!("auth.conflict"), Category::Conflict),
            Self::InvalidRecord => (error_code!("auth.invalid_record"), Category::Integrity),
            Self::Configuration => (error_code!("auth.configuration"), Category::Configuration),
            Self::Busy => (error_code!("auth.busy"), Category::ResourceExhausted),
            Self::Unavailable => (error_code!("auth.unavailable"), Category::Unavailable),
            Self::ResultUnknown => (error_code!("auth.result_unknown"), Category::ResultUnknown),
        };
        ErrorMetadata::new(code, category, Retry::Never)
    }
}
