//! 帳號認證與工作階段契約。
//!
//! ```
//! use ferrum_module_auth::LoginName;
//! assert!("Demo.User".parse::<LoginName>().is_ok_and(|name| name.as_str() == "demo.user"));
//! ```
#![forbid(unsafe_code)]

mod account;
mod error;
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
pub use login::{AccountChange, AccountStore, LoginDecision, PasswordService, login};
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
