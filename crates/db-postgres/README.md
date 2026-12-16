# ferrumcore-db-postgres

需驗證憑證的 SQLx PostgreSQL 連線池、交易及獨立遷移。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-db-postgres --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_db_postgres::Role;
    assert_ne!(Role::Service, Role::Migrator);
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)
