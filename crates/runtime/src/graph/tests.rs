use ferrum_error::{ErrorCategory, FerrumError};
use ferrum_kernel::{Capability, Version};
use proptest::prelude::*;

use super::*;
use crate::fixtures::*;

#[test]
fn disabled_modules_are_not_initialized_but_still_must_be_unique() {
    let mut registry = registry(vec![provider("user", "account")]);
    let duplicate = registry
        .register(module("user"))
        .expect_err("重複識別應拒絕");
    assert_eq!(duplicate.metadata().category(), ErrorCategory::Conflict);
    assert_eq!(
        duplicate.metadata().code().as_str(),
        "runtime.module.duplicate"
    );
    assert!(
        registry
            .plan(&Selection::default())
            .expect("無選配模組")
            .order()
            .is_empty()
    );
    assert_eq!(
        registry.modules.get(&id("user")).map(|m| m.offers().len()),
        Some(1)
    );
    assert!(matches!(
        registry.plan(&enabled(&["missing"])),
        Err(RuntimeError::MissingModule(_))
    ));
}

#[test]
fn unavailable_required_and_optional_providers_have_different_results() {
    let mut consumer = module("consumer");
    require(&mut consumer, "log", Cardinality::Optional);
    require(&mut consumer, "audit", Cardinality::All);
    let registry = registry(vec![consumer]);
    let plan = registry
        .plan(&enabled(&["consumer"]))
        .expect("所有能力都允許缺席");
    let bindings = plan.bindings(&id("consumer")).expect("已啟用模組應有清單");
    assert_eq!(bindings.len(), 2);
    assert!(bindings.values().all(Vec::is_empty));
    let missing = chain().plan(&enabled(&["api"])).expect_err("缺少必要能力");
    assert!(matches!(missing, RuntimeError::Missing(..)));
    assert_eq!(missing.metadata().category(), ErrorCategory::Configuration);
}

#[test]
fn a_mismatched_version_is_distinguishable_from_no_provider() {
    let mut user = module("user");
    user.provide(Capability {
        id: "login".parse().expect("能力"),
        version: Version::new(2, 0, 0),
    })
    .expect("測試提供者");
    let mut api = module("api");
    require(&mut api, "login", Cardinality::Required);
    let plan = registry(vec![api, user]).plan(&enabled(&["api", "user"]));
    assert!(matches!(plan, Err(RuntimeError::Incompatible(..))));
}

#[test]
fn ambiguity_requires_explicit_unique_selection() {
    let registry = chain();
    let mut selected = enabled(&["auth", "other", "user"]);
    let error = registry.plan(&selected).expect_err("不可依照先後順序選擇");
    assert!(
        matches!(error, RuntimeError::Ambiguous(_,_,names) if names == [id("other"), id("user")])
    );
    let key: CapabilityId = "account".parse().expect("測試能力");
    selected
        .bind(id("auth"), key.clone(), id("user"))
        .expect("明選合法候選");
    assert!(selected.bind(id("auth"), key.clone(), id("other")).is_err());
    let plan = registry.plan(&selected).expect("明確選擇後應可解析");
    let actual = plan.bindings(&id("auth")).and_then(|b| b.get(&key));
    assert_eq!(actual.map(Vec::as_slice), Some([id("user")].as_slice()));
}

#[test]
fn explicit_bindings_must_exist_and_match_the_declared_consumer() {
    let mut selected = enabled(&["auth", "user"]);
    let key: CapabilityId = "account".parse().expect("測試能力");
    assert!(selected.bind(id("no"), key.clone(), id("user")).is_err());
    selected
        .bind(id("auth"), key, id("other"))
        .expect("解析時檢查提供者");
    assert!(matches!(
        chain().plan(&selected),
        Err(RuntimeError::InvalidBinding(..))
    ));
    let mut selected = enabled(&["user"]);
    selected
        .bind(id("user"), "other".parse().expect("合法名稱"), id("user"))
        .expect("解析時檢查宣告");
    assert!(matches!(
        chain().plan(&selected),
        Err(RuntimeError::InvalidBinding(..))
    ));
}

#[test]
fn collections_have_deterministic_order_and_no_single_provider_override() {
    let mut consumer = module("api");
    require(&mut consumer, "event", Cardinality::All);
    let registry = registry(vec![
        provider("z", "event"),
        consumer,
        provider("a", "event"),
    ]);
    let mut selection = enabled(&["api", "a", "z"]);
    let plan = registry.plan(&selection).expect("集合應可解析");
    assert_eq!(plan.order(), [id("a"), id("z"), id("api")]);
    let key = "event".parse::<CapabilityId>().expect("測試能力");
    assert_eq!(
        plan.bindings(&id("api")).and_then(|r| r.get(&key)).cloned(),
        Some(vec![id("a"), id("z")])
    );
    selection
        .bind(id("api"), key, id("z"))
        .expect("延後檢查提供者");
    assert!(matches!(
        registry.plan(&selection),
        Err(RuntimeError::InvalidBinding(..))
    ));
}

#[test]
fn cycle_diagnostics_only_contain_the_closed_dependency_path() {
    let mut a = module("a");
    let mut b = provider("b", "b");
    let mut c = provider("c", "c");
    require(&mut a, "b", Cardinality::Required);
    require(&mut b, "c", Cardinality::Required);
    require(&mut c, "b", Cardinality::Required);
    let error = registry(vec![a, b, c])
        .plan(&enabled(&["a", "b", "c"]))
        .expect_err("應拒絕循環");
    assert!(matches!(error, RuntimeError::Cycle(path) if path == [id("b"),id("c"),id("b")]));
}

#[test]
fn self_binding_is_a_cycle() {
    let mut a = provider("a", "a");
    require(&mut a, "a", Cardinality::Required);
    let error = registry(vec![a])
        .plan(&enabled(&["a"]))
        .expect_err("自我相依應拒絕");
    assert!(matches!(error, RuntimeError::Cycle(path) if path == [id("a"),id("a")]));
}

#[test]
fn changing_a_provider_also_rebuilds_indirect_consumers() {
    let registry = chain();
    let first = registry
        .plan(&enabled(&["api", "auth", "user", "stable"]))
        .expect("初始方案");
    let second = registry
        .plan(&enabled(&["api", "auth", "other", "stable"]))
        .expect("替代方案");
    let changed = first.affected(&second);
    assert_eq!(
        changed,
        BTreeSet::from([id("api"), id("auth"), id("user"), id("other")])
    );
}

#[test]
fn capacity_limits_are_checked_before_resource_creation() {
    let mut registry = Registry::default();
    let mut selection = Selection::default();
    for n in 0..MAX_MODULES {
        let name = format!("m{n}");
        registry.register(module(&name)).expect("模組數仍在上限內");
        selection.enable(id(&name)).expect("啟用數仍在上限內");
    }
    assert!(matches!(
        registry.register(module("extra")),
        Err(RuntimeError::Capacity)
    ));
    assert!(matches!(
        selection.enable(id("extra")),
        Err(RuntimeError::Capacity)
    ));
    let mut consumer = module("consumer");
    for n in 0..=MAX_REQUIREMENTS {
        require(&mut consumer, &format!("c{n}"), Cardinality::Optional);
    }
    assert!(matches!(
        Registry::default().register(consumer),
        Err(RuntimeError::Capacity)
    ));
}

proptest! {
    #[test]
    fn permutations_of_a_dependency_chain_always_plan_providers_first(
        count in 1usize..18, shift in 0usize..128, reverse in any::<bool>()
    ) {
        let mut modules = Vec::new();
        let mut selection = Selection::default();
        let mut expected = Vec::new();
        for i in 0..count {
            let name = format!("m{i}");
            let mut item = provider(&name,&name);
            if i > 0 {
                require(&mut item,&format!("m{}",i-1),Cardinality::Required);
            }
            modules.push(item);
            selection.enable(id(&name)).expect("數量在預算內");
            expected.push(id(&name));
        }
        modules.rotate_left(shift % count);
        if reverse {modules.reverse();}
        let plan = registry(modules).plan(&selection).expect("無循環的相依鏈應成功");
        prop_assert_eq!(plan.order(), expected.as_slice());
    }
}
