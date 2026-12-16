use std::{fmt, str::FromStr, sync::Arc};

use crate::KernelError;

#[cfg(test)]
mod tests;

/// 唯一的模組識別碼。單段小寫 ASCII 蛇形名稱，最多 64 位元組。
///
/// ```
/// # fn main() -> Result<(), ferrum_kernel::KernelError> {
/// use ferrum_kernel::ModuleId;
/// let id: ModuleId = "user_profile".parse()?;
/// assert_eq!(id.as_str(), "user_profile");
/// assert!("user.profile".parse::<ModuleId>().is_err());
/// # Ok(())
/// # }
/// ```
///
/// ```compile_fail
/// use ferrum_kernel::{CapabilityId, ModuleId};
/// fn enable(_: ModuleId) {}
/// fn invalid(id: CapabilityId) { enable(id); }
/// ```
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ModuleId(Arc<str>);

impl ModuleId {
    /// 取得設定鍵與組裝診斷使用的唯一名稱。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ModuleId {
    type Err = KernelError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > 64 || !valid_segment(value) {
            return Err(KernelError::InvalidModuleId);
        }
        Ok(Self(value.into()))
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// 能力的穩定名稱，限 128 位元組。允許以句點分隔多段小寫 ASCII 蛇形名稱。
///
/// 名稱用於相依解析，不提供存取權。實際操作須由應用注入對應的型別契約。
///
/// ```
/// # fn main() -> Result<(), ferrum_kernel::KernelError> {
/// use ferrum_kernel::CapabilityId;
/// let id: CapabilityId = "account.lookup".parse()?;
/// assert_eq!(id.to_string(), "account.lookup");
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CapabilityId(Arc<str>);

impl CapabilityId {
    /// 取得比對能力契約用的穩定名稱。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for CapabilityId {
    type Err = KernelError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > 128 || !value.split('.').all(valid_segment) {
            return Err(KernelError::InvalidCapabilityId);
        }
        Ok(Self(value.into()))
    }
}

impl fmt::Display for CapabilityId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

fn valid_segment(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_lowercase())
        && value.split('_').all(|word| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}
