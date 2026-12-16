# ferrumcore-observability

結構化日誌及請求關聯識別。只記錄來源明確且可安全輸出的欄位。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-observability --open` 可查看 API 文件。

## 使用範例

```rust
fn main() -> Result<(), ferrum_observability::IdError> {
    let ids = ferrum_observability::Identifiers::issue()?;
    assert_eq!(ids.trace_id().len(), 32);
    Ok(())
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
