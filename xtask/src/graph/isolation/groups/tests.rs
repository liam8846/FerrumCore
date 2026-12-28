use super::*;
use proptest::prelude::*;

#[test]
fn cargo_agrees_on_redundant_local_features_with_weak_edges() -> io::Result<()> {
    let root = crate::workspace_root(&std::env::current_dir()?)?;
    for (manifest, name, short, expanded) in [
        (
            "Cargo.toml",
            "ferrumcore",
            "http2,jwt,redis",
            "http2,http,jwt,redis",
        ),
        (
            "templates/standard/Cargo.toml",
            "ferrumcore-standard",
            "auth,openapi,example",
            "auth,auth-storage,postgres,openapi,example",
        ),
    ] {
        let metadata = matrix::declarations(&root, manifest)?;
        let features = matrix::declared(&metadata, name)?
            .get("features")
            .ok_or(io::ErrorKind::InvalidData)?;
        assert_eq!(closure(features, short)?, closure(features, expanded)?);
        let resolve = |set| tree(&root, manifest, Some(name), Some(set), "all");
        assert_eq!(resolve(short)?, resolve(expanded)?);
    }
    Ok(())
}

#[test]
fn only_local_implications_merge_and_all_expectations_survive() -> io::Result<()> {
    let features =
        serde_json::json!({"a":["b","dep:driver"],"b":["c"],"c":["b"],"d":["driver?/c"]});
    let sets = ["", "a", "a,b", "a,b,c", "d", "c,d"].map(|s| (s.to_owned(), vec![HTTP]));
    let groups = group_by_features(&features, sets.into())?;
    assert_eq!(groups.len(), 4);
    assert_eq!(groups.iter().map(Group::len).sum::<usize>(), 6);
    assert!(groups.iter().any(|group| group.len() == 3));
    assert!(closure(&features, "unknown").is_err());
    Ok(())
}

proptest! {
    #[test]
    fn closure_is_idempotent_and_preserves_requested_features(mask in 0u8..16) {
        let features=serde_json::json!({"a":["b"],"b":["c"],"c":[],"d":["dep:crate"]});
        let names=["a","b","c","d"].into_iter().enumerate().filter_map(|(i,name)|(mask & (1<<i)!=0).then_some(name)).collect::<Vec<_>>();
        let active=closure(&features,&names.join(",")).expect("已宣告功能");
        prop_assert!(names.iter().all(|name|active.contains(*name)));
        let expanded=active.iter().cloned().collect::<Vec<_>>().join(",");
        prop_assert_eq!(closure(&features,&expanded).expect("展開功能"),active);
    }
}
