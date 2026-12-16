//! 模組 SQL 遷移依賴圖、校驗碼與歷史驗證。
//!
//! ```
//! assert!(ferrum_migration::Plan::new([]).is_ok());
//! ```
#![forbid(unsafe_code)]

mod error;
mod plan;
mod sql;

pub use error::MigrationError;
pub use plan::{Applied, Migration, MigrationMode, Plan, Revision};
