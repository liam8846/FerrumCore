# ferrumcore-openapi

從啟用中的公開端點產生 OpenAPI 3.1 契約。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-openapi --open` 可查看 API 文件。

## 使用範例

```rust
fn main() -> Result<(), ferrum_openapi::ContractError> {
    let empty = ferrum_openapi::Catalog::default().render(&[])?;
    assert!(empty.contains("\"paths\":{}"));
    Ok(())
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
