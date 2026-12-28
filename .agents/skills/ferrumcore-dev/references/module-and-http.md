# 業務模組與 HTTP 端點實戰參考

本文件提供可直接對應現行 FerrumCore API 的實作模式。所有範例均遵守 `#![forbid(unsafe_code)]`、僅使用 `///`／`//!` 註解、無 `unwrap`/`expect`/切片索引。

## 1. 建立端點（強制顯式宣告存取權限）

`Endpoint::{get, post, put, patch, delete, post_empty}` 與 `Endpoint::{json, query}` 回傳 `Result<EndpointDraft, ServerError>`。未呼叫 `.public()`、`.require_auth()` 或 `.require_scope(...)` 之前無法傳入 `Application::register`。

```rust
use ferrum_http::{ApiError, Endpoint, Reply, RequestContext, ServerError, SuccessStatus};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
struct CreateOrder {
    sku: String,
    qty: u32,
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct OrderView {
    id: u64,
    sku: String,
}

fn build_endpoints() -> Result<Vec<Endpoint>, ServerError> {
    let get_order = Endpoint::get("orders.get", "/api/v1/orders/{id}", |ctx: RequestContext| async move {
        let id: u64 = ctx.param_parse("id")?;
        let _page: Option<u32> = ctx.query_parse("page")?;
        Ok(Reply::ok(OrderView { id, sku: "SKU-1".to_owned() }))
    })?
    .require_scope("orders.read")?;

    let create_order = Endpoint::post(
        "orders.create",
        "/api/v1/orders",
        |ctx: RequestContext, input: CreateOrder| async move {
            let _actor = ctx.principal().ok_or_else(ApiError::unauthorized)?;
            Ok(Reply::created(OrderView { id: 1, sku: input.sku }))
        },
    )?
    .require_scope("orders.write")?
    .with_success_status(SuccessStatus::Created);

    let cancel_order = Endpoint::post_empty(
        "orders.cancel",
        "/api/v1/orders/{id}/cancel",
        |ctx: RequestContext| async move {
            let _id: u64 = ctx.param_parse("id")?;
            Ok(Reply::no_content())
        },
    )?
    .require_scope("orders.write")?
    .with_success_status(SuccessStatus::NoContent);

    Ok(vec![get_order, create_order, cancel_order])
}
```

### 要點
- `endpoint.id()` 的點號前綴**必須**等於所屬 `ModuleDescriptor.id()`（例如模組 `orders` 對應 `orders.get`）。
- `SuccessStatus` 須與 handler 實際回傳的 `Reply::ok/created/accepted/no_content` 一致，避免 OpenAPI 與執行期狀態碼飄移。
- `Endpoint::post_empty` 拒絕非空本文（回 `400`），且在 OpenAPI 須使用 `Catalog::describe_post_empty::<O>(&endpoint)`。

## 2. 強型別模組設定與熱重載快取

使用 `ModuleBundle::with_typed_config` 在啟動、`--check` 與每次熱重載時**只解析一次**並快取於世代快照中，避免每個請求重新反序列化。

```rust
use ferrum_http::{ModuleBundle, ModuleConfig, ModuleConfigDiagnostic, ServerError};
use ferrum_kernel::ModuleDescriptor;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOrderSettings {
    max_items: Option<u32>,
}

#[derive(Default)]
struct OrderConfig {
    max_items: u32,
}

fn load_order_config(
    descriptor: ModuleDescriptor,
    section: Option<&ModuleConfig>,
) -> Result<OrderConfig, ServerError> {
    let Some(section) = section else {
        return Ok(OrderConfig { max_items: 50 });
    };
    let module = descriptor.id().clone();
    let raw: RawOrderSettings = section.deserialize().map_err(|_| {
        ServerError::module_config(ModuleConfigDiagnostic::invalid_document(module.clone()))
    })?;
    let max_items = raw.max_items.unwrap_or(50);
    if max_items == 0 {
        return Err(ServerError::module_config(ModuleConfigDiagnostic::invalid_value(
            module,
            Some("max_items"),
            Some(ferrum_error::error_code!("orders.invalid_max_items")),
        )));
    }
    Ok(OrderConfig { max_items })
}
```

在 handler 內讀取：

```rust
let max_items = ctx
    .typed_config::<OrderConfig>()
    .map_or(50, |cfg| cfg.max_items);
```

## 3. `garde` 白名單安全轉接（`422` Problem JSON）

不可將 `garde::Report` 的原始錯誤字串回傳給用戶端，一律透過 `validate_garde` 或 `ValidationErrors::from_garde` 對應到靜態白名單：

```rust
use ferrum_error::error_code;
use ferrum_validation::validate_garde;

fn validate_payload(input: &impl garde::Validate<Context = ()>) -> Result<(), ferrum_validation::ValidationErrors> {
    let allowed = [
        ("sku", error_code!("orders.invalid_sku")),
        ("items.sku", error_code!("orders.invalid_item_sku")),
    ];
    validate_garde(input, &allowed, error_code!("validation.invalid"))
}
```

陣列索引路徑（如 `items[0].sku`）會自動正規化為 `items.sku`；未命中白名單或超長路徑一律落回根節點 `"$"`，最多保留 16 筆並標記 `truncated`。

## 4. OpenAPI 契約登錄

- 有 JSON 請求本文（`post`/`put`/`patch`）：`catalog.describe::<I, O>(&endpoint)`
- `get`：`catalog.describe_get::<O>(&endpoint)`
- `delete`：`catalog.describe_delete::<O>(&endpoint)`
- `post_empty`：`catalog.describe_post_empty::<O>(&endpoint)`
- 公開端點需宣告 401（如登入）：接著呼叫 `catalog.describe_unauthorized(&endpoint)`
- **注意**：`Application::contract` 為單例插槽，多個模組共用同一份 `Catalog`，在組裝層統一呼叫一次 `catalog.attach(application)`。

## 5. 多模組啟動組裝與背景維護

- `Application::configure` 最多 16 個，依註冊順序執行；禁止在回呼內巢狀註冊新的 `configure`。
- `Application::maintenance` 最多 16 個，由 `JoinSet` 併發監督；任一提早退出即觸發整體停機，關閉時於共享期限內排空，逾時執行 `abort_all()`。
- 簡單服務入口使用 `ferrum_http::bootstrap(env!("CARGO_CRATE_NAME"), || ...)`；需管理資料庫／指標反序釋放的服務使用 `ferrum_http::bootstrap_with_plan(env!("CARGO_CRATE_NAME"), start)`。

## 6. 記憶體內整合測試（`test-support`）

在 `Cargo.toml` 的 `[dev-dependencies]` 啟用 `test-support`（**嚴禁**加入正式 `[dependencies]`）：

```toml
[dev-dependencies]
ferrumcore-http = { workspace = true, features = ["test-support"] }
```

測試範例（完整經過正式 `Gate`、Host 白名單、認證、CSRF、Problem JSON 與熱重載）：

```rust
use ferrum_http::{Application, ServerError, TestRequest, TestService};

async fn check_endpoint(app: Application) -> Result<(), ServerError> {
    let mut service = TestService::start_from_toml(app, "[modules.orders]\nenabled=true").await?;
    let unauth = service.send(TestRequest::get("/api/v1/orders/1")).await?;
    assert_eq!(unauth.status(), 401);

    let ok = service
        .send(TestRequest::get("/api/v1/orders/1").bearer("valid-token"))
        .await?;
    assert_eq!(ok.status(), 200);

    let bad_id = service
        .send(TestRequest::get("/api/v1/orders/not-a-number").bearer("valid-token"))
        .await?;
    assert_eq!(bad_id.status(), 400);
    assert!(!String::from_utf8_lossy(bad_id.body()).contains("not-a-number"));

    assert!(service.reload_from_toml("[modules.orders]\nenabled=true\nmax_items=10").await?);
    service.shutdown().await
}
```
