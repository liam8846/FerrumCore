//! 跨模組共用的最小型別與生命週期契約，實際的註冊與組裝由執行環境負責。
//!
//! ```
//! use ferrum_kernel::{CapabilityId, ModuleId};
//!
//! # fn main() -> Result<(), ferrum_kernel::KernelError> {
//! let owner: ModuleId = "user".parse()?;
//! let lookup: CapabilityId = "user.account_lookup".parse()?;
//! assert_ne!(owner.as_str(), lookup.as_str());
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

mod capability;
mod descriptor;
mod error;
mod id;
mod lifecycle;
mod source;

pub use capability::{Capability, Cardinality, Requirement, Version};
pub use descriptor::ModuleDescriptor;
pub use error::KernelError;
pub use id::{CapabilityId, ModuleId};
pub use lifecycle::{GenerationId, ModuleState};
pub use source::SourceIdentity;

/// 單一已驗證主體的權限項數上限。儲存與授權端均須拒絕超額資料，不得截斷。
pub const MAX_PRINCIPAL_SCOPES: usize = 64;
