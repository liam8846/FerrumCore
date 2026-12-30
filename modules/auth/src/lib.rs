//! 帳號認證與工作階段契約。
//!
//! ```
//! use ferrum_module_auth::LoginName;
//! assert!("Demo.User".parse::<LoginName>().is_ok_and(|name| name.as_str() == "demo.user"));
//! ```
#![forbid(unsafe_code)]

mod account;
mod error;
#[cfg(feature = "http")]
mod http;
#[cfg(feature = "http")]
pub use http::{SessionHttp, SessionStats};
mod login;
#[cfg(test)]
mod memory;
#[cfg(feature = "password")]
mod password;
mod session;

pub use account::{
    AccountId, AccountVersion, Credentials, FailureWindow, LoginName, Password, PasswordRecord,
};
pub use error::AuthError;
pub use login::{AccountChange, AccountStore, LoginDecision, LoginTarget, PasswordService, login};
#[cfg(feature = "password")]
pub use password::Argon2id;
pub use session::{Session, SessionDigest, SessionId, SessionStore};

use ferrum_kernel::{KernelError, ModuleDescriptor, Version};

/// 建立認證模組描述，識別碼或版本無效時拒絕。
///
/// ```
/// assert!(ferrum_module_auth::descriptor().is_ok_and(|d| d.id().as_str() == "auth"));
/// ```
pub fn descriptor() -> Result<ModuleDescriptor, KernelError> {
    ModuleDescriptor::new(
        "auth".parse()?,
        "認證",
        Version::new(0, 1, 0),
        "帳號與工作階段管理",
    )
}

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub use postgres::{CleanupStats, OperationId, Permission, PostgresStore};

/// 建立依版本排序的認證遷移。任一修訂不合法時整份計畫失敗。
///
/// ```
/// assert!(ferrum_module_auth::migrations().is_ok_and(|p| p.ordered().len() == 18));
/// ```
#[cfg(feature = "migration")]
pub fn migrations() -> Result<ferrum_migration::Plan, ferrum_migration::MigrationError> {
    use ferrum_migration::{Migration, Plan, Revision};
    let statements = [
        include_str!("../migrations/001_schema.sql"),
        include_str!("../migrations/002_accounts.sql"),
        include_str!("../migrations/003_permissions.sql"),
        include_str!("../migrations/004_sessions.sql"),
        include_str!("../migrations/005_owner.sql"),
        include_str!("../migrations/006_expiry.sql"),
        include_str!("../migrations/007_operations.sql"),
        include_str!("../migrations/008_retention.sql"),
        include_str!("../migrations/009_usage.sql"),
        include_str!("../migrations/010_account_access.sql"),
        include_str!("../migrations/011_session_access.sql"),
        include_str!("../migrations/012_permission_access.sql"),
        include_str!("../migrations/013_operation_access.sql"),
        include_str!("../migrations/014_retired_tokens.sql"),
        include_str!("../migrations/015_retired_access.sql"),
        include_str!("../migrations/016_login_decoys.sql"),
        include_str!("../migrations/017_login_decoy_constraints.sql"),
        include_str!("../migrations/018_login_decoy_access.sql"),
    ];
    let mut previous = None;
    let mut entries = Vec::new();
    for (version, sql) in (1u32..).zip(statements) {
        let revision = Revision::new("auth", version)?;
        entries.push(Migration::new(revision.clone(), sql, previous)?);
        previous = Some(revision);
    }
    Plan::new(entries)
}
