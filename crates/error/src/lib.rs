//! 可獨立使用的錯誤契約。保留來源鏈供內部診斷，對外欄位由傳輸邊界另行篩選。
//!
//! ```
//! use ferrum_error::{ErrorCategory, ErrorCode, FerrumError, Retry};
//!
//! if let Err(error) = ErrorCode::new("invalid") {
//!     assert_eq!(error.metadata().category(), ErrorCategory::Validation);
//!     assert_eq!(error.metadata().retry(), Retry::Never);
//! }
//! ```
#![forbid(unsafe_code)]

mod code;
mod contract;

#[doc(hidden)]
pub use code::CodeLiteral;
pub use code::{ErrorCode, InvalidErrorCode};
pub use contract::{ErrorCategory, ErrorMetadata, FerrumError, Retry};
