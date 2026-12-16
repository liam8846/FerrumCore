//! 有界指標契約與選配的 Prometheus 輸出。
//!
//! ```
//! # fn main()->Result<(),ferrum_metrics::MetricError>{
//! let mut registry = ferrum_metrics::Registry::new(64)?;
//! registry.register(ferrum_metrics::Requests::definitions())?;
//! assert!(registry.series() <= 64);
//! # Ok(())}
//! ```
#![forbid(unsafe_code)]

#[cfg(feature = "prometheus")]
mod prometheus;
mod registry;
mod requests;
#[cfg(feature = "prometheus")]
pub use prometheus::Prometheus;
pub use registry::{Definition, Kind, Labels, MetricError, Registry};
pub use requests::Requests;
