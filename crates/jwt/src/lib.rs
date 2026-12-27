//! 只驗證指定簽發者的存取權杖。驗章通過仍須驗證撤銷狀態與即時權限。
//!
//! ```
//! assert_eq!(ferrum_jwt::JwtError::Rejected.to_string(),"拒絕存取權杖");
//! ```
#![forbid(unsafe_code)]

#[cfg(feature = "verify")]
mod verify;
#[cfg(feature = "verify")]
pub use verify::{Verified, Verifier};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};

/// 對外不可區分驗章及各宣告的拒絕原因。
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum JwtError {
    /// 缺少或無效的驗證政策與本機金鑰。
    #[error("驗證政策無效")]
    Configuration,
    /// 格式、簽章、金鑰選取或宣告不合規。
    #[error("拒絕存取權杖")]
    Rejected,
}

impl FerrumError for JwtError {
    fn metadata(&self) -> ErrorMetadata {
        match self {
            Self::Configuration => ErrorMetadata::new(
                error_code!("jwt.configuration"),
                ErrorCategory::Configuration,
                Retry::Never,
            ),
            Self::Rejected => ErrorMetadata::new(
                error_code!("jwt.rejected"),
                ErrorCategory::Unauthenticated,
                Retry::Never,
            ),
        }
    }
}
