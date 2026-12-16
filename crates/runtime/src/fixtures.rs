use ferrum_kernel::{Capability, Cardinality, ModuleDescriptor, ModuleId, Requirement, Version};

use crate::{Registry, Selection};

pub(crate) const V1: Version = Version::new(1, 0, 0);

pub(crate) fn id(name: &str) -> ModuleId {
    name.parse().expect("測試模組必須使用合法識別碼")
}

pub(crate) fn module(name: &str) -> ModuleDescriptor {
    ModuleDescriptor::new(id(name), "模組", V1, "測試模組").expect("測試模組應有完整描述")
}

pub(crate) fn provider(name: &str, capability: &str) -> ModuleDescriptor {
    let mut provider = module(name);
    provider
        .provide(Capability {
            id: capability.parse().expect("能力名稱應合法"),
            version: V1,
        })
        .expect("測試提供者應能宣告能力");
    provider
}

pub(crate) fn require(module: &mut ModuleDescriptor, name: &str, cardinality: Cardinality) {
    module
        .require(Requirement {
            capability: Capability {
                id: name.parse().expect("能力名稱應合法"),
                version: V1,
            },
            cardinality,
        })
        .expect("測試需求應可宣告");
}

pub(crate) fn enabled(names: &[&str]) -> Selection {
    let mut selection = Selection::default();
    for name in names {
        selection.enable(id(name)).expect("測試模組數須在上限內");
    }
    selection
}

pub(crate) fn registry(modules: Vec<ModuleDescriptor>) -> Registry {
    let mut registry = Registry::default();
    for module in modules {
        registry
            .register(module)
            .expect("測試用模組識別碼應保持唯一");
    }
    registry
}

pub(crate) fn chain() -> Registry {
    let mut handler = module("api");
    require(&mut handler, "login", Cardinality::Required);
    let mut auth = provider("auth", "login");
    require(&mut auth, "account", Cardinality::Required);
    registry(vec![
        handler,
        auth,
        provider("user", "account"),
        provider("other", "account"),
        module("stable"),
    ])
}
