use crate::CapabilityId;

#[cfg(test)]
mod tests;

/// 模組或能力的正式版本，依主版、次版與修補版排序。預覽版不參與自動匹配。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Version {
    /// 主版本。
    pub major: u32,
    /// 次版本。
    pub minor: u32,
    /// 修補版本。
    pub patch: u32,
}

impl Version {
    /// 建立三段數字版本。
    ///
    /// ```
    /// use ferrum_kernel::Version;
    /// assert!(Version::new(1, 0, 1) > Version::new(1, 0, 0));
    /// ```
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// 檢查提供版本是否滿足最低版本及相容範圍。
    /// 主版為零時固定次版，次版也為零時只接受相同修補版。
    ///
    /// ```
    /// use ferrum_kernel::Version;
    /// let required = Version::new(0, 2, 1);
    /// assert!(Version::new(0, 2, 3).satisfies(required));
    /// assert!(!Version::new(0, 3, 0).satisfies(required));
    /// ```
    pub fn satisfies(self, minimum: Self) -> bool {
        self >= minimum
            && self.major == minimum.major
            && (self.major != 0 || self.minor == minimum.minor)
            && (self.major != 0 || self.minor != 0 || self.patch == minimum.patch)
    }
}

/// 提供者實作的能力版本或使用方所需的最低版本。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Capability {
    /// 跨模組比對用的穩定識別碼。
    pub id: CapabilityId,
    /// 能力契約版本，獨立於提供者的模組版本。
    pub version: Version,
}

/// 解析相容提供者時必須遵守的基數。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cardinality {
    /// 必須能唯一決定一個提供者。
    Required,
    /// 允許沒有提供者，此時停用依賴這項能力的選配行為。多個候選仍須明選。
    Optional,
    /// 接受零至多個提供者，依模組識別碼升冪注入，逐一套用。
    All,
}

/// 組裝前即可讀取的能力需求。實際提供者由應用選擇。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Requirement {
    /// 需要的能力與最低相容版本。
    pub capability: Capability,
    /// 相容提供者的選擇規則。
    pub cardinality: Cardinality,
}

impl Requirement {
    /// 比對穩定名稱與版本。授權及多提供者的選擇另由組裝端執行。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_kernel::KernelError> {
    /// use ferrum_kernel::{Capability, Cardinality, Requirement, Version};
    /// let capability = Capability { id: "lookup".parse()?, version: Version::new(1, 0, 0) };
    /// let need = Requirement { capability: capability.clone(), cardinality: Cardinality::Required };
    /// assert!(need.accepts(&capability));
    /// # Ok(())
    /// # }
    /// ```
    pub fn accepts(&self, offer: &Capability) -> bool {
        self.capability.id == offer.id && offer.version.satisfies(self.capability.version)
    }
}
