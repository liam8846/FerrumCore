use super::*;
use proptest::prelude::*;

#[test]
fn exhaustive_partition_preserves_every_input_and_requirement() -> io::Result<()> {
    let root = crate::workspace_root(&std::env::current_dir()?)?;
    let items = singles(FACADE);
    let sets = (0..(1usize << FACADE_WIDTH))
        .map(|mask| subset(&items, mask))
        .collect();
    let groups = groups::partition(&root, "Cargo.toml", "ferrumcore", sets)?;
    assert_eq!(groups.len(), 20_736);
    assert_eq!(groups.iter().map(groups::Group::len).sum::<usize>(), 65_536);
    Ok(())
}

#[test]
fn metadata_rejects_an_unmodelled_feature_or_a_nonempty_default() {
    let known =
        serde_json::json!({"packages":[{"name":"app","features":{"default":[],"example":[]}}]});
    assert!(verify_names(&known, "app", BASIC).is_ok());
    for features in [
        serde_json::json!({"default":["example"],"example":[]}),
        serde_json::json!({"default":[],"example":[],"extra":[]}),
        serde_json::json!({"default":[]}),
    ] {
        let metadata = serde_json::json!({"packages":[{"name":"app","features":features}]});
        assert!(verify_names(&metadata, "app", BASIC).is_err());
    }
}

#[test]
fn safety_combinations_and_maximal_negative_sets_are_in_the_normal_gate() {
    let fast = combinations(FACADE);
    let items = singles(FACADE);
    assert_eq!(items.len(), FACADE_WIDTH);
    let labels = fast
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(labels.len(), fast.len());
    let mut mandatory = 0;
    for mask in 0usize..(1 << FACADE_WIDTH) {
        let count = mask.count_ones() as usize;
        if count < 2 {
            continue;
        }
        let (name, _) = subset(&items, mask);
        if count == 2 || count >= 15 || name.split(',').all(|feature| SAFETY.contains(&feature)) {
            assert!(labels.contains(name.as_str()));
            mandatory += 1;
        }
    }
    assert_eq!(mandatory, 236);
}

proptest! {
    #[test]
    fn subset_preserves_each_bit_and_its_requirements(mask in proptest::num::u16::ANY){
        let items=singles(FACADE);
        let (names,groups)=subset(&items,usize::from(mask));
        let chosen=names.split(',').filter(|s|!s.is_empty()).collect::<BTreeSet<_>>();
        prop_assert_eq!(chosen.len(),mask.count_ones() as usize);
        let mut dependencies=Vec::new();
        for (bit,(key,group)) in items.iter().enumerate(){
            let enabled=mask&(1u16<<bit)!=0;
            prop_assert_eq!(chosen.contains(key),enabled);
            if enabled {dependencies.extend_from_slice(group);}
        }
        prop_assert_eq!(groups,dependencies);
    }
}
