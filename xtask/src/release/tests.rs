use super::*;

#[test]
fn optional_and_build_edges_precede_consumers_but_dev_edges_do_not() -> io::Result<()> {
    let package = json!({"dependencies": [
        {"name":"ferrumcore-http","req":"^0.1.0","optional":true,"path":"http"},
        {"name":"ferrumcore-db","req":"^0.1.0","kind":"build","path":"db"},
        {"name":"xtask","kind":"dev","path":"tools"}
    ]});
    let graph = Graph::from([
        ("ferrumcore", dependencies(&package)?),
        ("ferrumcore-http", BTreeMap::new()),
        ("ferrumcore-db", BTreeMap::new()),
    ]);
    assert_eq!(
        order(&graph)?,
        ["ferrumcore-db", "ferrumcore-http", "ferrumcore"]
    );
    Ok(())
}

#[test]
fn cycles_and_missing_components_block_the_plan() {
    let mut graph = Graph::from([("a", BTreeMap::from([("b", "^1")]))]);
    assert!(order(&graph).is_err());
    graph.insert("b", BTreeMap::from([("a", "^1")]));
    assert!(order(&graph).is_err());
}

#[test]
fn private_or_unversioned_paths_cannot_enter_the_plan() {
    for (name, req) in [("xtask", "^1"), ("other", "^1"), ("ferrumcore-http", "*")] {
        assert!(
            dependencies(&json!({"dependencies":[{"path":"local","name":name,"req":req}]}))
                .is_err()
        );
    }
}

#[test]
fn workspace_must_keep_the_release_lock_and_synchronized_core() -> io::Result<()> {
    let mut members: Vec<_> = CORE
        .iter()
        .chain(INDEPENDENT)
        .chain(PRIVATE)
        .map(|name| {
            json!({"name":name,"version":"0.1.0","publish":[],"description":"測試",
            "repository":REPOSITORY,"license":"MIT OR Apache-2.0","dependencies":[]})
        })
        .collect();
    assert_eq!(candidates(&members)?.len(), 14);
    let first = members.first_mut().expect("應有核心成員");
    *first.get_mut("version").expect("已有版本") = json!("0.2.0");
    assert!(candidates(&members).is_err());
    let first = members.first_mut().expect("應有核心成員");
    *first.get_mut("version").expect("已有版本") = json!("0.1.0");
    *first.get_mut("publish").expect("已有發布設定") = Value::Null;
    assert!(candidates(&members).is_err());
    assert!(candidates(&[]).is_err());
    Ok(())
}
