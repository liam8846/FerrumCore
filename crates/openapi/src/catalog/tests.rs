use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Message {
    text: String,
}

fn route(id: &'static str, path: &'static str) -> Endpoint {
    Endpoint::post(id, path, |_, message: Message| async move {
        Ok(ferrum_http::Reply::ok(message))
    })
    .expect("靜態操作")
    .public()
}

#[test]
fn public_credential_rejection_keeps_security_empty() -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = route("demo.verify", "/api/v1/verify");
    let other = route("demo.echo", "/api/v1/echo");
    let mut catalog = Catalog::default();
    assert_eq!(
        catalog.describe_unauthorized(&endpoint),
        Err(ContractError::Mismatch)
    );
    catalog.describe::<Message, Message>(&endpoint)?;
    catalog.describe::<Message, Message>(&other)?;
    catalog.describe_unauthorized(&endpoint)?;
    let doc: Value = serde_json::from_str(&catalog.render(&[&endpoint, &other])?)?;
    let op = doc
        .pointer("/paths/~1api~1v1~1verify/post")
        .expect("驗證操作");
    assert_eq!(op.get("security"), Some(&json!([])));
    assert_eq!(
        op.pointer(
            "/responses/401/content/application~1problem+json/schema/properties/status/enum"
        ),
        Some(&json!([401]))
    );
    assert!(
        doc.pointer("/paths/~1api~1v1~1echo/post/responses/401")
            .is_none()
    );
    Ok(())
}

#[test]
fn only_active_operations_and_models_are_exposed() -> Result<(), Box<dyn std::error::Error>> {
    let first = route("demo.one", "/api/v1/one");
    let second = route("demo.two", "/api/v1/two");
    let mut catalog = Catalog::default();
    catalog.describe::<Message, Message>(&first)?;
    catalog.describe::<Message, Message>(&second)?;
    let empty = catalog.render(&[])?;
    assert!(!empty.contains("Message"));
    assert!(!empty.contains("demo."));
    assert!(!empty.contains("health"));
    let active = catalog.render(&[&first])?;
    assert!(!active.contains("demo.two"));
    let document: Value = serde_json::from_str(&active)?;
    let op = document
        .pointer("/paths/~1api~1v1~1one/post")
        .expect("啟用操作");
    assert_eq!(op.get("operationId"), Some(&json!("demo.one")));
    assert_eq!(op.get("security"), Some(&json!([])));
    let model = json!({"$ref":"#/components/schemas/Message"});
    assert_eq!(
        op.pointer("/requestBody/content/application~1json/schema"),
        Some(&model)
    );
    assert_eq!(
        op.pointer("/responses/200/content/application~1json/schema"),
        Some(&model)
    );
    assert_eq!(
        document.pointer("/components/schemas/Message/properties/text/type"),
        Some(&json!("string"))
    );
    assert_eq!(
        document.pointer("/components/schemas/Message/additionalProperties"),
        Some(&Value::Bool(false))
    );
    let validation = op
        .pointer("/responses/422/content/application~1problem+json/schema")
        .expect("欄位問題");
    assert_eq!(
        validation.get("required"),
        Some(&json!([
            "type", "title", "status", "code", "trace_id", "errors"
        ]))
    );
    assert_eq!(
        validation.pointer("/properties/errors/maxItems"),
        Some(&json!(16))
    );
    assert_eq!(
        validation.pointer("/properties/status/enum"),
        Some(&json!([422]))
    );
    assert_eq!(
        catalog.render(&[&first, &second])?,
        catalog.render(&[&second, &first])?
    );
    Ok(())
}

#[test]
fn different_types_paths_and_duplicate_names_fail_closed() -> Result<(), Box<dyn std::error::Error>>
{
    let route_a = route("demo.one", "/api/v1/one");
    let alias = route("demo.one", "/api/v1/two");
    let collision = route("demo.two", "/api/v1/one");
    let mismatch = Endpoint::post("demo.one", "/api/v1/one", |_, value: u32| async move {
        Ok(ferrum_http::Reply::ok(value))
    })?
    .public();
    let mut catalog = Catalog::default();
    assert_eq!(catalog.render(&[&route_a]), Err(ContractError::Mismatch));
    assert_eq!(
        catalog.describe::<String, Message>(&route_a),
        Err(ContractError::Mismatch)
    );
    catalog.describe::<Message, Message>(&route_a)?;
    for item in [&alias, &collision, &route_a] {
        assert_eq!(
            catalog.describe::<Message, Message>(item),
            Err(ContractError::Conflict)
        );
    }
    for item in [&alias, &mismatch] {
        assert_eq!(catalog.render(&[item]), Err(ContractError::Mismatch));
    }
    assert_eq!(
        catalog.render(&[&route_a, &route_a]),
        Err(ContractError::Conflict)
    );
    assert_eq!(
        catalog.render(&[&route_a; 257]),
        Err(ContractError::Capacity)
    );
    for error in [
        ContractError::Conflict,
        ContractError::Mismatch,
        ContractError::Capacity,
        ContractError::Invalid,
    ] {
        assert_eq!(error.metadata().retry(), Retry::Never);
    }
    Ok(())
}

#[test]
fn incompatible_schema_names_cannot_silently_override_each_other() {
    use utoipa::PartialSchema;
    let same = vec![
        ("Shared".into(), Message::schema()),
        ("Shared".into(), String::schema()),
    ];
    assert!(matches!(
        collect(&mut BTreeMap::new(), &same),
        Err(ContractError::Conflict)
    ));
    let invalid = vec![("../external".into(), String::schema())];
    assert!(matches!(
        collect(&mut BTreeMap::new(), &invalid),
        Err(ContractError::Invalid)
    ));
}

#[test]
fn get_and_post_can_share_a_path_with_custom_info_and_params()
-> Result<(), Box<dyn std::error::Error>> {
    let get_op = Endpoint::get("demo.get", "/api/v1/items/{id}", |_| async {
        Ok(ferrum_http::Reply::ok(Message { text: "ok".into() }))
    })?
    .public();
    let post_op = Endpoint::post(
        "demo.create",
        "/api/v1/items/{id}",
        |_, msg: Message| async move { Ok(ferrum_http::Reply::ok(msg)) },
    )?
    .public();
    let mut catalog = Catalog::with_info("自訂服務", "2.1.0");
    catalog.describe_get::<Message>(&get_op)?;
    catalog.describe::<Message, Message>(&post_op)?;
    let rendered = catalog.render(&[&get_op, &post_op])?;
    let doc: Value = serde_json::from_str(&rendered)?;
    assert_eq!(doc.pointer("/info/title"), Some(&json!("自訂服務")));
    assert_eq!(doc.pointer("/info/version"), Some(&json!("2.1.0")));
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1items~1{id}/get/operationId"),
        Some(&json!("demo.get"))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1items~1{id}/post/operationId"),
        Some(&json!("demo.create"))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1items~1{id}/get/parameters/0/name"),
        Some(&json!("id"))
    );
    Ok(())
}

#[test]
fn custom_success_statuses_render_matching_openapi_responses()
-> Result<(), Box<dyn std::error::Error>> {
    use ferrum_http::{Reply, RequestContext, SuccessStatus};
    let create_op = Endpoint::post(
        "demo.create",
        "/api/v2/items",
        |_ctx: RequestContext, msg: Message| async move { Ok(Reply::created(msg)) },
    )?
    .public()
    .with_success_status(SuccessStatus::Created);
    let delete_op = Endpoint::delete(
        "demo.delete",
        "/api/v2/items/{id}",
        |_ctx: RequestContext| async move { Ok(Reply::no_content()) },
    )?
    .public()
    .with_success_status(SuccessStatus::NoContent);
    let mut catalog = Catalog::default();
    catalog.describe::<Message, Message>(&create_op)?;
    catalog.describe_delete::<()>(&delete_op)?;
    let rendered = catalog.render(&[&create_op, &delete_op])?;
    let doc: Value = serde_json::from_str(&rendered)?;
    assert!(
        doc.pointer("/paths/~1api~1v2~1items/post/responses/201/content/application~1json/schema")
            .is_some()
    );
    assert!(
        doc.pointer("/paths/~1api~1v2~1items/post/responses/200")
            .is_none()
    );
    let no_content = doc
        .pointer("/paths/~1api~1v2~1items~1{id}/delete/responses/204")
        .expect("204 回應");
    assert!(no_content.get("content").is_none());
    assert!(doc.pointer("/components/securitySchemes").is_none());
    Ok(())
}

#[test]
fn protected_endpoints_emit_bearer_security_scheme_and_401_response()
-> Result<(), Box<dyn std::error::Error>> {
    use ferrum_http::{Reply, RequestContext};
    let protected = Endpoint::get(
        "demo.secret",
        "/api/v1/secret",
        |_ctx: RequestContext| async move { Ok(Reply::ok(Message { text: "ok".into() })) },
    )?
    .require_scope("secret.read")?;
    let mut catalog = Catalog::default();
    catalog.describe_get::<Message>(&protected)?;
    let rendered = catalog.render(&[&protected])?;
    let doc: Value = serde_json::from_str(&rendered)?;
    assert_eq!(
        doc.pointer("/components/securitySchemes/bearerAuth/scheme"),
        Some(&json!("bearer"))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1secret/get/security"),
        Some(&json!([{"bearerAuth": []}]))
    );
    assert!(
        doc.pointer("/paths/~1api~1v1~1secret/get/responses/401/content/application~1problem+json")
            .is_some()
    );
    Ok(())
}

fn cookie_test_endpoints() -> Result<[Endpoint; 4], Box<dyn std::error::Error>> {
    use ferrum_http::{CookieName, CookiePolicy};
    let session = CookieName::new("__Host-session").map_err(|_| "Session 名稱無效")?;
    let refresh = CookieName::new("__Host-refresh").map_err(|_| "Refresh 名稱無效")?;
    let account = Endpoint::get("demo.account", "/api/v1/account", |_| async {
        Ok(ferrum_http::Reply::ok(1_u8))
    })?
    .require_auth()
    .with_cookie_policy(CookiePolicy::default().authenticate_with(session.clone()))?;
    let renew = Endpoint::post(
        "demo.refresh",
        "/api/v1/refresh",
        |_, value: u8| async move { Ok(ferrum_http::Reply::ok(value)) },
    )?
    .require_auth()
    .with_cookie_policy(
        CookiePolicy::default()
            .authenticate_with(refresh.clone())
            .write(refresh),
    )?;
    let login = Endpoint::post("demo.login", "/api/v1/login", |_, value: u8| async move {
        Ok(ferrum_http::Reply::ok(value))
    })?
    .public()
    .with_cookie_policy(CookiePolicy::default().write(session))?;
    let bearer = Endpoint::get("demo.bearer", "/api/v1/bearer", |_| async {
        Ok(ferrum_http::Reply::ok(1_u8))
    })?
    .require_auth();
    Ok([account, renew, login, bearer])
}

#[test]
fn cookie_session_contract_matches_active_operation_policies()
-> Result<(), Box<dyn std::error::Error>> {
    let [account, renew, login, bearer] = cookie_test_endpoints()?;
    let mut catalog = Catalog::default();
    catalog.describe_get::<u8>(&account)?;
    catalog.describe_get::<u8>(&bearer)?;
    catalog.describe::<u8, u8>(&renew)?;
    catalog.describe::<u8, u8>(&login)?;
    let doc: Value = serde_json::from_str(&catalog.render(&[&account, &renew, &login, &bearer])?)?;
    assert_eq!(
        doc.pointer("/components/securitySchemes/cookieAuth___Host-session"),
        Some(&json!({"type": "apiKey", "in": "cookie", "name": "__Host-session"}))
    );
    assert_eq!(
        doc.pointer("/components/securitySchemes/cookieAuth___Host-refresh/name"),
        Some(&json!("__Host-refresh"))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1account/get/security"),
        Some(&json!([{"cookieAuth___Host-session": []}]))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1refresh/post/security"),
        Some(&json!([{"cookieAuth___Host-refresh": []}]))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1login/post/security"),
        Some(&json!([]))
    );
    assert_eq!(
        doc.pointer("/paths/~1api~1v1~1bearer/get/security"),
        Some(&json!([{"bearerAuth": []}]))
    );
    assert!(
        doc.pointer("/paths/~1api~1v1~1account/get/parameters")
            .is_none()
    );
    assert_cookie_write_contract(&doc);
    let bare: Value = serde_json::from_str(&catalog.render(&[&bearer])?)?;
    assert!(
        bare.pointer("/components/securitySchemes/cookieAuth___Host-session")
            .is_none()
    );
    Ok(())
}

fn assert_cookie_write_contract(doc: &Value) {
    for path in ["login", "refresh"] {
        let base = format!("/paths/~1api~1v1~1{path}/post");
        assert_eq!(
            doc.pointer(&format!("{base}/parameters/0/name")),
            Some(&json!("X-CSRF-Protection"))
        );
        assert_eq!(
            doc.pointer(&format!("{base}/parameters/0/required")),
            Some(&json!(true))
        );
        assert_eq!(
            doc.pointer(&format!("{base}/parameters/0/schema/enum")),
            Some(&json!(["1"]))
        );
        for status in [200, 400, 403] {
            let headers = format!("{base}/responses/{status}/headers");
            assert!(doc.pointer(&format!("{headers}/Set-Cookie")).is_some());
            assert_eq!(
                doc.pointer(&format!("{headers}/Cache-Control/schema/enum")),
                Some(&json!(["no-store"]))
            );
        }
        assert!(
            doc.pointer(&format!("{base}/responses/500/headers/Set-Cookie"))
                .is_none()
        );
    }
}

#[test]
fn empty_post_contract_omits_request_body_and_rejects_mismatched_describers()
-> Result<(), Box<dyn std::error::Error>> {
    use ferrum_http::{Reply, SuccessStatus};
    let trigger = Endpoint::post_empty("demo.trigger", "/api/v1/items/{id}/run", |_| async {
        Ok(Reply::no_content())
    })?
    .public()
    .with_success_status(SuccessStatus::NoContent);
    let regular_post = Endpoint::post("demo.echo", "/api/v1/echo", |_, _: ()| async {
        Ok(Reply::no_content())
    })?
    .public();
    let mut catalog = Catalog::default();
    assert_eq!(
        catalog.describe::<(), ()>(&trigger),
        Err(ContractError::Mismatch)
    );
    assert_eq!(
        catalog.describe_post_empty::<()>(&regular_post),
        Err(ContractError::Mismatch)
    );
    catalog.describe_post_empty::<()>(&trigger)?;
    let doc: Value = serde_json::from_str(&catalog.render(&[&trigger])?)?;
    let op = doc
        .pointer("/paths/~1api~1v1~1items~1{id}~1run/post")
        .expect("無本文 POST 操作");
    assert_eq!(op.get("operationId"), Some(&json!("demo.trigger")));
    assert!(op.get("requestBody").is_none());
    assert!(op.pointer("/responses/204").is_some());
    assert_eq!(op.pointer("/parameters/0/name"), Some(&json!("id")));
    Ok(())
}
