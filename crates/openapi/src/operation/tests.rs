use super::*;

#[test]
fn rejects_external_or_unresolved_model_references() {
    for reference in [
        "https://example.invalid/data",
        "#/components/schemas/Absent",
        "#/paths/a",
    ] {
        let doc = json!({"properties":[{"$ref":reference}]});
        assert!(!resolves(&doc, &doc));
    }
    let valid =
        json!({"components":{"schemas":{"Nested":{"type":"integer"}}},"field":reference("Nested")});
    assert!(resolves(&valid, &valid));
}

#[test]
fn incorrect_route_count_fails_even_when_document_is_valid() {
    let doc = OpenApi::new(
        utoipa::openapi::Info::new("測試", "1.0"),
        utoipa::openapi::Paths::new(),
    );
    assert_eq!(
        encode(doc, 1, 1, false, BTreeSet::new()),
        Err(ContractError::Mismatch)
    );
}
