//! 需驗證憑證的 SQLx PostgreSQL 連線池、交易及獨立遷移。
//!
//! ```
//! use ferrum_db_postgres::Role;
//! assert_ne!(Role::Service,Role::Migrator);
//! ```
#![forbid(unsafe_code)]

mod config;
mod error;
mod migrate;
mod pool;
mod transaction;
pub use config::{ConnectionSettings, Role};
pub use error::{PostgresError, SettingsIssue, TransactionError};
pub use ferrum_db::Isolation;
pub use pool::Database;
pub use sqlx;
