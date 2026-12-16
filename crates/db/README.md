# ferrumcore-db

資料庫能力、連線預算與交易失敗契約。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-db --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_db::{Engine, Isolation};
    assert!(Engine::Postgres18.supports(Isolation::Serializable));
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
