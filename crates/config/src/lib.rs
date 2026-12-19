//! 純同步、無全域狀態的設定載入與快照驗證。
//!
//! ```
//! use ferrum_config::{Loader, Source};
//! # fn main() -> Result<(), ferrum_config::ConfigError> {
//! let settings = Loader::default()
//!     .toml(Source::DefaultFile, "[modules.example]\nenabled = true")?
//!     .load()?;
//! assert_eq!(settings.enabled().count(), 1);
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

mod error;
mod loader;
mod net;
mod raw;
mod settings;

pub use error::{ConfigError, Issue};
pub use loader::{Loader, Source};
pub use net::IpNet;
pub use settings::{Changes, ModuleConfig, SameSite, Settings, schema};
