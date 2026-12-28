use super::*;

#[test]
fn only_exact_members_can_be_selected() {
    let packages = [serde_json::json!({"name":"demo"})];
    assert!(member(&packages, Some("demo")));
    for invalid in [None, Some("*"), Some("demo --workspace"), Some("--all")] {
        assert!(!member(&packages, invalid));
    }
}

#[test]
fn changes_include_transitive_dependents_or_require_full_verification() {
    let root = Path::new("workspace");
    let packages=["app","bridge","base","other","xtask"].map(|name|{
        let dep=match name {"bridge"=>"base","app"=>"bridge",_=>"external"};
        serde_json::json!({"name":name,"manifest_path":root.join(name).join("Cargo.toml"),"dependencies":[{"name":dep}]})
    });
    assert_eq!(
        select(root, &packages, "base/src/lib.rs\0"),
        Some(BTreeSet::from([
            "app".into(),
            "bridge".into(),
            "base".into()
        ]))
    );
    for paths in [
        "",
        "Cargo.lock\0",
        "xtask/src/lib.rs\0",
        "base/src/lib.rs\0other/Cargo.toml\0",
    ] {
        assert_eq!(select(root, &packages, paths), None);
    }
}
