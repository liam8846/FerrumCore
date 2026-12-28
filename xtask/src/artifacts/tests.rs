use super::*;

#[test]
fn wrong_activation_or_exposed_health_fails_export() {
    let empty = r#"{"openapi":"3.1.0","paths":{}}"#;
    assert!(matches_contract(empty, false));
    assert!(!matches_contract(empty, true));
    for line in [
        "",
        r#"{"openapi":"3.0.0","paths":{}}"#,
        r#"{"openapi":"3.1.0","paths":{},"extra":"/health/live"}"#,
    ] {
        assert!(!matches_contract(line, false));
    }
}

#[test]
fn contract_check_uses_structure_instead_of_matching_fragments() {
    assert!(matches_contract(
        r#"{ "paths": { }, "openapi": "3.1.0" }"#,
        false
    ));
    assert!(!matches_contract(
        r#"{"openapi":"3.1.0","paths":{},"extra":"\/health\/live"}"#,
        false
    ));
    assert!(!matches_contract(
        r#"{"openapi":"3.1.0","paths":{"/api/v1/greet":{}},"operationId":"example.greet","x":"application/problem+json"}"#,
        true
    ));
    assert!(!matches_contract(r#"{"openapi":"3.1.0","paths":{}"#, false));
}

#[test]
fn incomplete_problem_responses_never_pass() {
    let mut responses = serde_json::Map::new();
    for status in [
        400, 403, 404, 405, 408, 413, 415, 422, 429, 500, 502, 503, 504,
    ] {
        let mut required = vec!["type", "title", "status", "code", "trace_id"];
        if status == 422 {
            required.push("errors");
        }
        let schema = serde_json::json!({"type":"object","required":required,"properties":{
            "type":{"type":"string","format":"uri"},"title":{"type":"string"},"code":{"type":"string"},
            "trace_id":{"type":"string","pattern":TRACE_PATTERN},"status":{"type":"integer","enum":[status]},
            "errors":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"object","required":["path","code"],"properties":{
                "path":{"type":"string","maxLength":128},
                "code":{"type":"string","enum":["validation.required","validation.invalid_structure","validation.invalid"]}
            }}}
        }});
        responses.insert(
            status.to_string(),
            serde_json::json!({"content":{"application/problem+json":{"schema":schema}}}),
        );
    }
    let mut document = serde_json::Value::Object(responses);
    document.get_mut("429").and_then(serde_json::Value::as_object_mut).expect("限流回應").insert("headers".into(),serde_json::json!({"Retry-After":{"required":true,"schema":{"type":"integer","minimum":0}}}));
    assert!(problem_responses(&document));
    for path in [
        "/502",
        "/429/headers/Retry-After",
        "/429/headers/Retry-After/schema/type",
        "/422/content/application~1problem+json/schema/properties/errors/items/properties/path/maxLength",
        "/422/content/application~1problem+json/schema/properties/errors/items/properties/code/enum",
        "/503/content/application~1problem+json/schema/properties/title/type",
        "/429/content/application~1problem+json/schema/properties/trace_id/pattern",
    ] {
        let mut invalid = document.clone();
        *invalid.pointer_mut(path).expect("既有契約欄位") = serde_json::Value::Null;
        assert!(!problem_responses(&invalid));
    }
    let pointer = "/422/content/application~1problem+json/schema/required";
    document
        .pointer_mut(pointer)
        .and_then(serde_json::Value::as_array_mut)
        .expect("必要欄位")
        .pop();
    assert!(!problem_responses(&document));
}

#[test]
fn binary_name_is_platform_specific() {
    assert_eq!(
        binary("tool"),
        OsString::from(format!("tool{}", std::env::consts::EXE_SUFFIX))
    );
}
