use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use ferrum_kernel::{CapabilityId, Cardinality, ModuleDescriptor, ModuleId, Requirement};

use crate::RuntimeError;

#[cfg(test)]
mod tests;

const MAX_MODULES: usize = 128;
const MAX_REQUIREMENTS: usize = 64;

/// 單一模組各能力所選定的提供者，集合依模組識別碼排序。
pub type Bindings = BTreeMap<CapabilityId, Vec<ModuleId>>;

type Choices = BTreeMap<ModuleId, BTreeMap<CapabilityId, ModuleId>>;

/// 應用明確啟用的模組與提供者選擇。預設不啟用任何模組。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    enabled: BTreeSet<ModuleId>,
    choices: Choices,
}

impl Selection {
    /// 明確啟用模組。超過 128 個不同模組時拒絕。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut selection = ferrum_runtime::Selection::default();
    /// selection.enable("user".parse()?)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn enable(&mut self, id: ModuleId) -> Result<(), RuntimeError> {
        if self.enabled.len() >= MAX_MODULES && !self.enabled.contains(&id) {
            return Err(RuntimeError::Capacity);
        }
        self.enabled.insert(id);
        Ok(())
    }

    /// 為已啟用的消費者指定單值提供者。重複選擇不覆蓋原值。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut selection = ferrum_runtime::Selection::default();
    /// selection.enable("auth".parse()?)?;
    /// selection.bind("auth".parse()?, "account.lookup".parse()?, "user".parse()?)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn bind(
        &mut self,
        consumer: ModuleId,
        capability: CapabilityId,
        provider: ModuleId,
    ) -> Result<(), RuntimeError> {
        if !self.enabled.contains(&consumer) {
            return Err(RuntimeError::InvalidBinding(consumer, capability));
        }
        let choices = self.choices.entry(consumer.clone()).or_default();
        if choices.len() >= MAX_REQUIREMENTS {
            return Err(RuntimeError::Capacity);
        }
        match choices.entry(capability) {
            Entry::Vacant(entry) => {
                entry.insert(provider);
            }
            Entry::Occupied(entry) => {
                return Err(RuntimeError::InvalidBinding(consumer, entry.key().clone()));
            }
        }
        Ok(())
    }
}

/// 初始化前的登錄表，所有來源必須透過同一登錄入口。
#[derive(Default)]
pub struct Registry {
    modules: BTreeMap<ModuleId, ModuleDescriptor>,
}

impl Registry {
    /// 加入純描述，相同識別即使未啟用也立即失敗。每模組最多各 64 筆提供與需求。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use ferrum_kernel::{ModuleDescriptor, Version};
    /// let module = ModuleDescriptor::new("demo".parse()?, "範例", Version::new(1, 0, 0), "問候")?;
    /// let mut registry = ferrum_runtime::Registry::default();
    /// registry.register(module.clone())?;
    /// assert!(registry.register(module).is_err());
    /// # Ok(())
    /// # }
    /// ```
    pub fn register(&mut self, module: ModuleDescriptor) -> Result<(), RuntimeError> {
        let count = self.modules.len();
        let Entry::Vacant(entry) = self.modules.entry(module.id().clone()) else {
            return Err(RuntimeError::Duplicate(module.id().clone()));
        };
        if count >= MAX_MODULES
            || module.requirements().len() > MAX_REQUIREMENTS
            || module.offers().len() > MAX_REQUIREMENTS
        {
            return Err(RuntimeError::Capacity);
        }
        entry.insert(module);
        Ok(())
    }

    /// 在建立資源前解析所有已啟用模組的能力、相容版本、歧義和循環。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    /// let plan = ferrum_runtime::Registry::default().plan(&Default::default())?;
    /// assert!(plan.order().is_empty());
    /// # Ok(())
    /// # }
    /// ```
    pub fn plan(&self, selection: &Selection) -> Result<Plan, RuntimeError> {
        let mut active = BTreeMap::new();
        for id in &selection.enabled {
            let module = self
                .modules
                .get(id)
                .ok_or_else(|| RuntimeError::MissingModule(id.clone()))?;
            active.insert(id, module);
        }
        let mut bindings = BTreeMap::new();
        for (&id, &module) in &active {
            let choices = selection.choices.get(id);
            let required = resolve_module(module, choices, &active)?;
            bindings.insert(id.clone(), required);
        }
        let order = topological_order(&bindings)?;
        Ok(Plan { order, bindings })
    }
}

type Active<'a> = BTreeMap<&'a ModuleId, &'a ModuleDescriptor>;

fn resolve_module(
    module: &ModuleDescriptor,
    choices: Option<&BTreeMap<CapabilityId, ModuleId>>,
    active: &Active<'_>,
) -> Result<Bindings, RuntimeError> {
    let mut dependencies = Bindings::new();
    for need in module.requirements() {
        let key = &need.capability.id;
        let explicit = choices.and_then(|items| items.get(key));
        let providers = resolve(module.id(), need, explicit, active)?;
        dependencies.insert(key.clone(), providers);
    }
    if let Some(key) = choices
        .into_iter()
        .flat_map(|map| map.keys())
        .find(|id| !dependencies.contains_key(id))
    {
        return Err(RuntimeError::InvalidBinding(
            module.id().clone(),
            key.clone(),
        ));
    }
    Ok(dependencies)
}

fn resolve(
    consumer: &ModuleId,
    need: &Requirement,
    explicit: Option<&ModuleId>,
    active: &Active<'_>,
) -> Result<Vec<ModuleId>, RuntimeError> {
    let key = &need.capability.id;
    let mut offered = false;
    let mut candidates = Vec::new();
    for module in active.values() {
        if let Some(offer) = module.offers().find(|offer| offer.id == *key) {
            offered = true;
            if need.accepts(offer) {
                candidates.push(module.id().clone());
            }
        }
    }
    if let Some(provider) = explicit {
        if need.cardinality == Cardinality::All || !candidates.contains(provider) {
            return Err(RuntimeError::InvalidBinding(consumer.clone(), key.clone()));
        }
        return Ok(vec![provider.clone()]);
    }
    match (need.cardinality, candidates.len()) {
        (Cardinality::All, _) | (Cardinality::Optional, 0) | (_, 1) => Ok(candidates),
        (_, 0) if offered => Err(RuntimeError::Incompatible(consumer.clone(), key.clone())),
        (_, 0) => Err(RuntimeError::Missing(consumer.clone(), key.clone())),
        _ => Err(RuntimeError::Ambiguous(
            consumer.clone(),
            key.clone(),
            candidates,
        )),
    }
}

/// 經驗證的確定性啟動計畫。關閉順序為啟動順序的反向。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    order: Vec<ModuleId>,
    bindings: BTreeMap<ModuleId, Bindings>,
}

impl Plan {
    /// 提供者先於消費者的啟動順序。
    pub fn order(&self) -> &[ModuleId] {
        &self.order
    }

    /// 僅取得指定模組宣告過的能力。未啟用的模組沒有綁定。
    pub fn bindings(&self, id: &ModuleId) -> Option<&Bindings> {
        self.bindings.get(id)
    }

    #[cfg(test)]
    pub(crate) fn affected(&self, next: &Self) -> BTreeSet<ModuleId> {
        self.affected_with(next, &BTreeSet::new())
    }

    pub(crate) fn affected_with(
        &self,
        next: &Self,
        changed: &BTreeSet<ModuleId>,
    ) -> BTreeSet<ModuleId> {
        let mut affected: BTreeSet<_> = self
            .order
            .iter()
            .chain(&next.order)
            .filter(|id| self.bindings(id) != next.bindings(id) || changed.contains(*id))
            .cloned()
            .collect();
        for id in &next.order {
            let replaced = next
                .bindings(id)
                .into_iter()
                .flat_map(|map| map.values())
                .flatten()
                .any(|provider| affected.contains(provider));
            if replaced {
                affected.insert(id.clone());
            }
        }
        affected
    }
}

fn topological_order(graph: &BTreeMap<ModuleId, Bindings>) -> Result<Vec<ModuleId>, RuntimeError> {
    let mut remaining: BTreeMap<_, BTreeSet<_>> = graph
        .iter()
        .map(|(id, needs)| (id, needs.values().flatten().collect()))
        .collect();
    let mut order = Vec::with_capacity(graph.len());
    while !remaining.is_empty() {
        let Some((&next, _)) = remaining.iter().find(|(_, edges)| edges.is_empty()) else {
            return Err(RuntimeError::Cycle(cycle_path(&remaining)?));
        };
        remaining.remove(next);
        for edges in remaining.values_mut() {
            edges.remove(next);
        }
        order.push(next.clone());
    }
    Ok(order)
}

fn cycle_path(
    graph: &BTreeMap<&ModuleId, BTreeSet<&ModuleId>>,
) -> Result<Vec<ModuleId>, RuntimeError> {
    let mut path = Vec::new();
    let mut current = *graph.keys().next().ok_or(RuntimeError::InvalidState)?;
    loop {
        if let Some(index) = path.iter().position(|id| id == current) {
            let mut cycle = path.split_off(index);
            cycle.push(current.clone());
            return Ok(cycle);
        }
        path.push(current.clone());
        current = graph
            .get(current)
            .and_then(|ids| ids.first())
            .ok_or(RuntimeError::InvalidState)?;
    }
}
