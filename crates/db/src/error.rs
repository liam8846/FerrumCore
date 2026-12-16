use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

#[cfg(test)]
mod tests;

/// 不含 SQL、資料內容及驅動細節的資料庫錯誤分類。
#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Failure {
    /// 連線及時間預算無效。
    #[error("資料庫預算不合法")]
    Budget,
    /// 無法再接收等待者。
    #[error("資料庫容量不足")]
    Saturated,
    /// 操作尚未提交即逾時。
    #[error("資料庫作業逾時")]
    Timeout,
    /// 唯一性約束衝突。
    #[error("資料已存在")]
    Duplicate,
    /// 關聯資料不存在或仍被使用。
    #[error("資料關聯衝突")]
    Relation,
    /// 輸入違反資料完整性規則。
    #[error("資料不符合限制")]
    Constraint,
    /// 交易無法序列化。
    #[error("交易順序衝突")]
    Serialization,
    /// 資料庫中止死鎖交易。
    #[error("交易鎖定衝突")]
    Deadlock,
    /// 權限不足或角色不符合用途。
    #[error("拒絕資料庫操作")]
    Denied,
    /// 查詢未找到目標資料列。
    #[error("找不到目標資料")]
    NotFound,
    /// 引擎或結構與預期不同。
    #[error("版本或結構不相容")]
    Incompatible,
    /// 連線或伺服器不可用。
    #[error("資料庫不可用")]
    Unavailable,
    /// 回復結果無法確認，須淘汰連線。
    #[error("無法確認交易回復結果")]
    Rollback,
    /// 提交已送出但沒有取得可靠結果，重試前須對帳。
    #[error("無法確認交易提交結果")]
    CommitUnknown,
}

impl FerrumError for Failure {
    fn metadata(&self) -> ErrorMetadata {
        use ErrorCategory as C;
        use Retry as R;
        let (code, category, retry) = match self {
            Self::Budget => (error_code!("db.invalid_budget"), C::Configuration, R::Never),
            Self::Saturated => (
                error_code!("db.saturated"),
                C::ResourceExhausted,
                R::Conditional,
            ),
            Self::Timeout => (error_code!("db.timeout"), C::Timeout, R::Conditional),
            Self::Duplicate => (error_code!("db.duplicate"), C::Conflict, R::Never),
            Self::Relation => (error_code!("db.relation"), C::Integrity, R::Never),
            Self::Constraint => (error_code!("db.constraint"), C::Validation, R::Never),
            Self::Serialization => (error_code!("db.serialization"), C::Conflict, R::Conditional),
            Self::Deadlock => (error_code!("db.deadlock"), C::Conflict, R::Conditional),
            Self::Denied => (error_code!("db.denied"), C::Forbidden, R::Never),
            Self::NotFound => (error_code!("db.not_found"), C::NotFound, R::Never),
            Self::Incompatible => (error_code!("db.incompatible"), C::Configuration, R::Never),
            Self::Unavailable => (
                error_code!("db.unavailable"),
                C::Unavailable,
                R::Conditional,
            ),
            Self::Rollback => (
                error_code!("db.rollback_failed"),
                C::ResultUnknown,
                R::VerifyFirst,
            ),
            Self::CommitUnknown => (
                error_code!("db.commit_unknown"),
                C::ResultUnknown,
                R::VerifyFirst,
            ),
        };
        ErrorMetadata::new(code, category, retry)
    }
}
