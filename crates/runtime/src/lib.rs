//! 在發布世代前完成模組解析與準備，切換後等待舊工作結束。
//!
//! ```
//! use ferrum_runtime::{Registry, Selection};
//! # fn main() -> Result<(), ferrum_runtime::RuntimeError> {
//! assert!(Registry::default().plan(&Selection::default())?.order().is_empty());
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

mod blocking;
#[cfg(feature = "controlled-files")]
mod controlled;
mod error;
mod graph;
mod lifecycle;
mod publication;

#[cfg(test)]
mod fixtures;

pub use blocking::Blocking;
#[cfg(feature = "controlled-files")]
pub use controlled::read_controlled;
pub use error::{Phase, RuntimeError};
pub use graph::{Bindings, Plan, Registry, Selection};
pub use lifecycle::{Budget, Lifecycle, Outcome, Preparation, Runtime};
pub use publication::{Lease, Reader};
