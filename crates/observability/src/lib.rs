//! 結構化日誌及請求關聯識別。只記錄來源明確且可安全輸出的欄位。
//!
//! ```
//! # fn main() -> Result<(), ferrum_observability::IdError> {
//! let ids = ferrum_observability::Identifiers::issue()?;
//! assert_eq!(ids.trace_id().len(), 32);
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

mod ids;
mod logging;

pub use ids::{IdError, Identifiers};
pub use logging::{LogError, LogGuard, LogOptions, event, install, install_with, request};
