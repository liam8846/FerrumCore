//! 以有界的欄位錯誤與強型別單位隔離輸入驗證工具。
//!
//! ```
//! use ferrum_validation::parse_timeout;
//! assert!(parse_timeout("runtime.timeout", "0s").is_err());
//! ```
#![forbid(unsafe_code)]

mod duration;
mod garde_bridge;
mod report;

pub use duration::parse_timeout;
pub use garde_bridge::validate_garde;
pub use report::{FieldError, ValidationErrors};
