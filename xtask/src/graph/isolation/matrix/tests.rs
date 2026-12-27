use super::*;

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
