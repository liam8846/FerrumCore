//! FerrumCore 的統一入口。預設只提供錯誤與核心契約，應用自行組裝模組。
//!
//! ```
//! use ferrum::{error::FerrumError, kernel::ModuleId};
//!
//! let invalid = "Bad Name".parse::<ModuleId>();
//! assert!(invalid.is_err_and(|e| e.metadata().code().as_str() == "kernel.invalid_module_id"));
//! ```
#![forbid(unsafe_code)]

pub use ferrum_error as error;
pub use ferrum_kernel as kernel;

#[cfg(feature = "config")]
pub use ferrum_config as config;
#[cfg(feature = "db")]
pub use ferrum_db as db;
#[cfg(feature = "postgres")]
pub use ferrum_db_postgres as postgres;
#[cfg(feature = "health")]
pub use ferrum_health as health;
#[cfg(feature = "http")]
pub use ferrum_http as http;
#[cfg(feature = "jwt")]
pub use ferrum_jwt as jwt;
#[cfg(feature = "metrics")]
pub use ferrum_metrics as metrics;
#[cfg(feature = "migration")]
pub use ferrum_migration as migration;
#[cfg(feature = "observability")]
pub use ferrum_observability as observability;
#[cfg(feature = "openapi")]
pub use ferrum_openapi as openapi;
#[cfg(feature = "redis")]
pub use ferrum_redis as redis;
#[cfg(feature = "runtime")]
pub use ferrum_runtime as runtime;
#[cfg(feature = "validation")]
pub use ferrum_validation as validation;

/// HTTP 認證與 Session Cookie 契約。實際業務模組由應用組裝。
///
/// ```
/// let session = ferrum::auth::CookieName::new("__Host-session");
/// assert!(session.is_ok());
/// ```
#[cfg(feature = "auth")]
pub mod auth {
    pub use ferrum_http::{
        AuthHeaders, AuthRequirement, AuthenticationContext, Authenticator, CookieAuthenticator,
        CookieName, CookiePolicy, CookieValue, LoginLimit, Principal, authenticator_fn,
    };
}
