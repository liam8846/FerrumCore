# ferrumcore

FerrumCore 的統一入口。預設只提供錯誤與核心契約，應用自行組裝模組。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore --open` 可查看 API 文件。

選配功能包括 `auth`（透過 `ferrum::auth` 提供 HTTP 認證與 Cookie 契約，私有業務模組由應用直接組裝）、`config`、`db`、`health`、`http`、`metrics`、`migration`、`observability`、`openapi`、`postgres`、`prometheus`、`runtime`、`validation`。

## 使用範例

```rust
fn main() {
    use ferrum::{error::FerrumError, kernel::ModuleId};

    let invalid = "Bad Name".parse::<ModuleId>();
    assert!(invalid.is_err_and(|e| e.metadata().code().as_str() == "kernel.invalid_module_id"));
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
