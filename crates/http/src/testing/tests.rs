use std::net::IpAddr;

use ferrum_kernel::{ModuleDescriptor, Version};
use serde_json::json;

use super::*;
use crate::{
    ApiError, AuthHeaders, ClientInfo, Endpoint, ModuleBundle, Principal, Reply, RequestContext,
    authenticator_fn,
};

fn demo_module() -> ModuleDescriptor {
    ModuleDescriptor::new(
        "demo".parse().expect("有效模組"),
        "範例",
        Version::new(1, 0, 0),
        "測試用模組",
    )
    .expect("模組描述")
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DemoConfig {
    prefix: Option<String>,
}

fn build_app() -> Result<Application, ServerError> {
    let public_item = Endpoint::get("demo.item", "/api/v1/items/{id}", |ctx| async move {
        let id: u64 = ctx.param_parse("id")?;
        let prefix = ctx
            .typed_config::<DemoConfig>()
            .and_then(|cfg| cfg.prefix.as_deref())
            .unwrap_or("item");
        Ok(Reply::ok(json!({ "id": id, "label": prefix })))
    })?
    .public();
    let write_item = Endpoint::post(
        "demo.create",
        "/api/v1/items",
        |ctx: RequestContext, value: serde_json::Value| async move {
            let sub = ctx
                .principal()
                .ok_or_else(ApiError::unauthorized)?
                .subject()
                .to_owned();
            Ok(Reply::created(json!({ "by": sub, "value": value })))
        },
    )?
    .require_scope("items.write")?;
    let auth = authenticator_fn(|headers: AuthHeaders, _: ClientInfo| async move {
        match headers.bearer_token() {
            Some("reader") => Principal::new("usr-r", []),
            Some("writer") => Principal::new("usr-w", ["items.write".to_owned()]),
            _ => Err(ApiError::unauthorized()),
        }
    });
    let bundle =
        ModuleBundle::new(demo_module(), [public_item, write_item]).with_typed_config(|section| {
            let Some(section) = section else {
                return Ok(DemoConfig { prefix: None });
            };
            section
                .deserialize::<DemoConfig>()
                .map_err(|_| ServerError::Argument)
        });
    Application::default()
        .authenticator(auth)?
        .register_module(bundle)
}

#[tokio::test]
async fn test_service_enforces_host_auth_and_param_parse_safely() -> Result<(), ServerError> {
    let service =
        TestService::start_from_toml(build_app()?, "[modules.demo]\nenabled=true").await?;
    let no_host = service
        .send(TestRequest::get("/api/v1/items/7").without_host())
        .await?;
    assert_eq!(no_host.status(), 400);
    assert_eq!(
        no_host.header("content-type"),
        Some("application/problem+json")
    );

    let ok_get = service.send(TestRequest::get("/api/v1/items/7")).await?;
    assert_eq!(ok_get.status(), 200);
    assert_eq!(
        ok_get.json_value().expect("JSON"),
        json!({ "id": 7, "label": "item" })
    );

    let bad_param = service
        .send(TestRequest::get("/api/v1/items/secret-not-num"))
        .await?;
    assert_eq!(bad_param.status(), 400);
    assert!(
        !String::from_utf8_lossy(bad_param.body()).contains("secret-not-num"),
        "不得回顯非法路徑參數原文"
    );

    let unauth = service
        .send(TestRequest::post("/api/v1/items").json(&json!({"ok": true}))?)
        .await?;
    assert_eq!(unauth.status(), 401);

    let forbidden = service
        .send(
            TestRequest::post("/api/v1/items")
                .bearer("reader")
                .json(&json!({"ok": true}))?,
        )
        .await?;
    assert_eq!(forbidden.status(), 403);

    let created = service
        .send(
            TestRequest::post("/api/v1/items")
                .bearer("writer")
                .json(&json!({"ok": true}))?,
        )
        .await?;
    assert_eq!(created.status(), 201);
    assert_eq!(
        created.json_value().expect("JSON"),
        json!({ "by": "usr-w", "value": { "ok": true } })
    );
    service.shutdown().await
}

#[tokio::test]
async fn test_service_supports_reload_rollback_and_custom_peer_ip() -> Result<(), ServerError> {
    let mut service = TestService::start_from_toml(
        build_app()?,
        "[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.demo]\nenabled=true\nprefix='v1'",
    )
    .await?;
    let first = service.send(TestRequest::get("/api/v1/items/1")).await?;
    assert_eq!(
        first.json_value().expect("JSON"),
        json!({ "id": 1, "label": "v1" })
    );

    assert!(
        service
            .reload_from_toml(
                "[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.demo]\nenabled=true\nprefix='v2'",
            )
            .await?
    );
    let second = service.send(TestRequest::get("/api/v1/items/2")).await?;
    assert_eq!(
        second.json_value().expect("JSON"),
        json!({ "id": 2, "label": "v2" })
    );

    assert!(
        service
            .reload_from_toml(
                "[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.demo]\nenabled=true\nunknown=1",
            )
            .await
            .is_err()
    );
    let preserved = service
        .send_from(
            IpAddr::from([192, 0, 2, 10]),
            TestRequest::get("/api/v1/items/3"),
        )
        .await?;
    assert_eq!(preserved.status(), 200);
    assert_eq!(
        preserved.json_value().expect("JSON"),
        json!({ "id": 3, "label": "v2" })
    );
    service.shutdown().await
}
