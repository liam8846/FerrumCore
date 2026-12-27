//! Redis 連線契約，僅在選用 driver 時編入驅動。
//!
//! ```
//! use ferrum_redis::RedisError;
//! assert_eq!(RedisError::Unavailable.to_string(), "Redis 暫時無法使用");
//! ```
#![forbid(unsafe_code)]

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

#[cfg(feature = "driver")]
mod driver;
#[cfg(feature = "driver")]
pub use driver::{Quota, Redis, RedisStats};

/// 對外僅提供分類，禁止附帶伺服器回覆、位址或秘密。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RedisError {
    /// 設定或憑證格式錯誤。
    #[error("Redis 設定無效")]
    Configuration,
    /// 無法確認服務或角色。
    #[error("Redis 暫時無法使用")]
    Unavailable,
    /// 已達並行上限。
    #[error("Redis 容量不足")]
    Capacity,
    /// 扣取前兩份配額的欄位數不同，已拒絕且未寫入。不可自行重播。
    #[error("Redis 配額欄位數不符")]
    CountMismatch,
    /// 已發送操作但無法確認結果。不得重播。
    #[error("Redis 結果未明")]
    Unknown,
}

impl FerrumError for RedisError {
    fn metadata(&self) -> ErrorMetadata {
        let (code, category, retry) = match self {
            Self::Configuration => (
                error_code!("redis.configuration"),
                ErrorCategory::Configuration,
                Retry::Never,
            ),
            Self::Unavailable => (
                error_code!("redis.unavailable"),
                ErrorCategory::Unavailable,
                Retry::Conditional,
            ),
            Self::Capacity => (
                error_code!("redis.capacity"),
                ErrorCategory::ResourceExhausted,
                Retry::Conditional,
            ),
            Self::CountMismatch => (
                error_code!("redis.quota.count_mismatch"),
                ErrorCategory::Integrity,
                Retry::Never,
            ),
            Self::Unknown => (
                error_code!("redis.result_unknown"),
                ErrorCategory::ResultUnknown,
                Retry::VerifyFirst,
            ),
        };
        ErrorMetadata::new(code, category, retry)
    }
}
