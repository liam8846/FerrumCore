//! 從啟用中的公開端點產生 OpenAPI 3.1 契約。
//!
//! ```
//! # fn main()->Result<(),ferrum_openapi::ContractError>{
//! let empty=ferrum_openapi::Catalog::default().render(&[])?;
//! assert!(empty.contains("\"paths\":{}"));
//! # Ok(())}
//! ```
#![forbid(unsafe_code)]

mod catalog;
mod operation;
pub use catalog::{Catalog, ContractError};
