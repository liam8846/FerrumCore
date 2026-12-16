# ferrumcore-validation

以有界的欄位錯誤與強型別單位隔離輸入驗證工具。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-validation --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_validation::parse_timeout;
    assert!(parse_timeout("runtime.timeout", "0s").is_err());
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
