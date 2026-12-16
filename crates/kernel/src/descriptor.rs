use std::collections::{BTreeMap, btree_map::Entry};

use crate::{Capability, CapabilityId, KernelError, ModuleId, Requirement, Version};

#[cfg(test)]
mod tests;

/// 已編入程式的模組描述。只儲存靜態中繼資料與能力，不持有連線、任務或服務。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleDescriptor {
    id: ModuleId,
    name: &'static str,
    version: Version,
    description: &'static str,
    offers: BTreeMap<CapabilityId, Capability>,
    requirements: BTreeMap<CapabilityId, Requirement>,
}

impl ModuleDescriptor {
    /// 建立尚未宣告任何能力的模組。描述應使用繁體中文。
    ///
    /// # 錯誤
    /// 名稱或說明只有空白時回傳 [`KernelError::MissingMetadata`]。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_kernel::KernelError> {
    /// use ferrum_kernel::{ModuleDescriptor, Version};
    /// let module = ModuleDescriptor::new("user".parse()?, "帳號", Version::new(1, 0, 0), "管理帳號")?;
    /// assert_eq!(module.id().as_str(), "user");
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(
        id: ModuleId,
        name: &'static str,
        version: Version,
        description: &'static str,
    ) -> Result<Self, KernelError> {
        if name.trim().is_empty() || description.trim().is_empty() {
            return Err(KernelError::MissingMetadata);
        }
        Ok(Self {
            id,
            name,
            version,
            description,
            offers: BTreeMap::new(),
            requirements: BTreeMap::new(),
        })
    }

    /// 登錄使用的唯一識別碼。
    pub fn id(&self) -> &ModuleId {
        &self.id
    }

    /// 適合顯示的名稱，不作為查找鍵。
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// 模組自身的版本。
    pub fn version(&self) -> Version {
        self.version
    }

    /// 模組所負責的業務或技術能力。
    pub fn description(&self) -> &'static str {
        self.description
    }

    /// 按能力名稱排序的提供清單。空集合表示無提供能力。
    pub fn offers(&self) -> impl ExactSizeIterator<Item = &Capability> {
        self.offers.values()
    }

    /// 按能力名稱排序的需求。空集合表示不依賴其他能力。
    pub fn requirements(&self) -> impl ExactSizeIterator<Item = &Requirement> {
        self.requirements.values()
    }

    /// 宣告一項能力。重複識別碼回傳 [`KernelError::DuplicateOffer`]，保留原宣告。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_kernel::KernelError> {
    /// use ferrum_kernel::{Capability, ModuleDescriptor, Version};
    /// let version = Version::new(1, 0, 0);
    /// let mut module = ModuleDescriptor::new("user".parse()?, "帳號", version, "管理帳號")?;
    /// module.provide(Capability { id: "account.lookup".parse()?, version })?;
    /// assert_eq!(module.offers().len(), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn provide(&mut self, capability: Capability) -> Result<(), KernelError> {
        let Entry::Vacant(entry) = self.offers.entry(capability.id.clone()) else {
            return Err(KernelError::DuplicateOffer);
        };
        entry.insert(capability);
        Ok(())
    }

    /// 宣告所需能力。重複識別碼回傳 [`KernelError::DuplicateRequirement`]，保留原宣告。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_kernel::KernelError> {
    /// use ferrum_kernel::{Capability, Cardinality, ModuleDescriptor, Requirement, Version};
    /// let version = Version::new(1, 0, 0);
    /// let mut module = ModuleDescriptor::new("auth".parse()?, "登入", version, "驗證身分")?;
    /// let capability = Capability { id: "account.lookup".parse()?, version };
    /// module.require(Requirement { capability, cardinality: Cardinality::Required })?;
    /// assert_eq!(module.requirements().len(), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn require(&mut self, requirement: Requirement) -> Result<(), KernelError> {
        let Entry::Vacant(entry) = self.requirements.entry(requirement.capability.id.clone())
        else {
            return Err(KernelError::DuplicateRequirement);
        };
        entry.insert(requirement);
        Ok(())
    }
}
