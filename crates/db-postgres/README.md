# ferrumcore-db-postgres

需驗證憑證的 SQLx PostgreSQL 連線池、交易及獨立遷移。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-db-postgres --open` 可查看 API 文件。

## 啟動、排空與檔案

組裝服務時把同一個啟動截止時間傳給 `Database::connect_from_env_until` 和 `Database::compatible_until`，先確認 PostgreSQL 16 至 18、角色、TLS、容量及遷移相容性，再開始服務。使用 `Role::Service` 處理請求，遷移操作另用 `Role::Migrator`。所有連線以受控 CA 及 VerifyFull 驗證。設定的主機必須符合憑證 SAN。

密碼使用受控單行檔案。密碼與 CA 需由受信任的維運程序在同目錄原子替換，路徑不得包含連結或重新解析點。檔案核對與 SQLx 選項建構使用受限阻塞工作，排隊、連線及檢查沿用較早期限。更新連線設定時先準備及驗證新實例，再切換與排空。現有連線池不會因替換檔案自動更換憑證。

呼叫交易時向下傳遞請求截止時間。錯誤或取消路徑不重用狀態未確認的連線。失去提交確認時先查證結果，禁止直接重送。停止接收並排空請求後，呼叫 `Database::close_until` 並沿用總停機期限。即使期限已到也會關閉借用入口。關閉逾時不得視為已清空。

### 環境隔離

不要讓子程序繼承不必要的 PostgreSQL 變數。現有選項建構會拒絕 `PGOPTIONS`、`PGSSLCERT`、`PGSSLKEY` 與 `PGPASSWORD`。受控主機若是 DNS 名稱，只要環境存在 `PGHOSTADDR`，即便為空、格式無效或恰與 DNS 同址，也在建立 SQLx 選項及撥號前回報 `postgres.forbidden_pg_env`。部署時需從服務的啟動環境排除此變數。明確 IPv4 或 IPv6 則固定以該 IP 撥號。兩種模式均保留 VerifyFull、受控 CA、SCRAM 和角色隔離，程式不修改主機環境。Windows 在延伸路徑工作目錄中若遇到初始化逾期，先核對 SQLx 的本機通訊端路徑探查耗時，詳見工作區 `docs/platform-validation.md`。不得為此放寬連線、TLS 或逾時檢查。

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
