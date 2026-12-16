# ferrumcore-migration

模組 SQL 遷移依賴圖、校驗碼與歷史驗證。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-migration --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    assert!(ferrum_migration::Plan::new([]).is_ok());
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
