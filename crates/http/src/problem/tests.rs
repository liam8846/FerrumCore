use ferrum_error::error_code;
use serde_json::json;

use super::*;
use crate::fixtures::{ids, json};

#[test]
fn supported_language_uses_highest_acceptable_weight_and_a_bounded_fallback() {
    let mut map = HeaderMap::new();
    for (value, expected) in [
        ("en-GB", Language::English),
        ("fr, en-US;q=0.8, zh;q=0.3", Language::English),
        ("zh-TW;q=1, en;q=0.9", Language::TraditionalChinese),
        ("zh-Hant;q=0.1, en;q=0", Language::TraditionalChinese),
        ("ja, en;q=NaN", Language::TraditionalChinese),
        ("en;q=2", Language::TraditionalChinese),
        ("en;unexpected", Language::TraditionalChinese),
    ] {
        map.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static(value));
        assert_eq!(Language::preferred(&map), expected);
    }
    map.insert(
        header::ACCEPT_LANGUAGE,
        HeaderValue::from_str(&"en,".repeat(86)).expect("過長語系"),
    );
    assert_eq!(Language::preferred(&map), Language::TraditionalChinese);
}

#[tokio::test]
async fn internal_response_is_replaced_with_localized_public_problem() {
    let raw = (StatusCode::INTERNAL_SERVER_ERROR, "private diagnostic").into_response();
    let response = finalize(raw, ids(), Language::English, "urn:test:", false);
    let headers = response.headers();
    assert_eq!(
        headers.get(header::CONTENT_TYPE).expect("媒體"),
        "application/problem+json"
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL).expect("快取"),
        "no-store"
    );
    assert_eq!(headers.get(header::CONTENT_LANGUAGE).expect("語系"), "en");
    assert_eq!(headers.get(header::VARY).expect("變動"), "Accept-Language");
    assert_eq!(
        json(response).await,
        json!({
            "status":500, "title":"Internal error", "code":"http.internal",
            "type":"urn:test:http.internal", "trace_id":ids().trace_id()
        })
    );
}

#[tokio::test]
async fn bounded_validation_report_redacts_private_rules() {
    let mut report = ValidationErrors::new("name", error_code!("user.private"));
    for _ in 0..15 {
        assert!(report.push("name", error_code!("validation.required")));
    }
    assert!(!report.push("name", error_code!("validation.invalid")));
    let mut raw = StatusCode::UNPROCESSABLE_ENTITY.into_response();
    raw.extensions_mut().insert(report);
    let body = json(finalize(
        raw,
        ids(),
        Language::default(),
        "urn:test:",
        false,
    ))
    .await;
    assert_eq!(
        body.pointer("/errors/0/code"),
        Some(&json!("validation.invalid"))
    );
    assert_eq!(
        body.pointer("/errors/15/code"),
        Some(&json!("validation.required"))
    );
    assert!(body.pointer("/errors/16").is_none());
    assert_eq!(body.get("truncated"), Some(&json!(true)));
}
