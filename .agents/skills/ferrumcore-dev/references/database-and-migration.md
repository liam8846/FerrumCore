# PostgreSQL 交易與結構遷移參考

## 1. 交易與截止時間傳播

`Database::transaction`、`try_transaction` 與 `query` 均接受 `impl Into<tokio::time::Instant>`，可直接傳入 `ctx.lifetime().deadline()`（`std::time::Instant`），不必手動 `.into()`。

```rust
use ferrum_db_postgres::{Database, Isolation, PostgresError, sqlx};
use ferrum_error::error_code;
use ferrum_http::RequestContext;

async fn insert_record(
    database: &Database,
    ctx: &RequestContext,
    message: &str,
) -> Result<(), PostgresError> {
    let operation_id = ctx.request_id();
    let msg = message.to_owned();
    database
        .transaction(
            Isolation::ReadCommitted,
            ctx.lifetime().deadline(),
            async move |conn| {
                sqlx::query(
                    "INSERT INTO ferrum_example.greetings (operation_id, message) VALUES ($1, $2)",
                )
                .bind(operation_id)
                .bind(msg)
                .execute(conn)
                .await?;
                ctx.mark_mutation(error_code!("db.commit_unknown"));
                Ok(())
            },
        )
        .await
}
```

### 不變條件
- 寫入操作提交或可能造成副作用前**必須**呼叫 `ctx.mark_mutation(...)`，讓逾時或取消回傳 `503` + `ResultUnknown`（`Retry::VerifyFirst`），避免呼叫端盲目重試。
- 需要區分資料庫錯誤與領域中止時，改用 `Database::try_transaction` 處理 `TransactionError<E>`。
- 全面使用參數化查詢；動態排序／識別碼僅能以靜態允許清單映射。
- 禁止跨 `.await` 持有同步鎖。

## 2. 新增模組結構遷移清單

1. **放置 SQL**：於 `modules/<name>/migrations/001_schema.sql`、`002_<table>.sql` 使用遞增版本與明確 schema 名稱。
2. **遵守單語句 DDL 白名單**：
   - 禁止多語句 `;` 串接、註解 `--`／`/*`、`CONCURRENTLY`、提權關鍵字與任何觸及 `ferrum_meta` 的語句。
   - 已套用的遷移版本與檔案內容**不可修改**，變更結構一律新增版本。
3. **註冊於模組 `migrations()`**：使用 `Revision::new("<module>", version)` 與 `Migration::new(...)` 建立 `Plan`。
4. **雙邊同步註冊（最常遺漏）**：
   - `apps/migrator/src/main.rs`（以及 `templates/standard/apps/migrator/src/main.rs`）的 `Plan::merge([...])`
   - `apps/server/src/postgres.rs`（以及 `templates/standard/src/postgres.rs`）的 `load_plan()`
5. **授予 `ferrum_service` 最小權限**：遷移角色（`ferrum_migrator`）套用結構後，僅對服務角色（`ferrum_service`）授予必要的 `USAGE`／`SELECT`／`INSERT`／`UPDATE`／`DELETE`，禁止賦予 DDL 權限。
6. **離線快取**：新增 `sqlx::query!`／`query_file!` 後須同步產生 `.sqlx/query-*.json` 並納入版本控制。

## 3. 本機開發資料庫與遷移驗證

在根工作區執行：

```text
cargo xtask dev-db up
cargo xtask dev-db status
cargo xtask dev-db env
```

帶入 `dev-db env` 輸出的環境變數後依序驗證：

```text
cargo run --locked -p ferrumcore-migrator -- --plan
cargo run --locked -p ferrumcore-migrator -- --apply
cargo run --locked -p ferrumcore-migrator -- --check
```

若 `migrator` 失敗，stderr 會以固定格式輸出 `遷移工作未完成：<code>（<安全中文摘要>）`，不含資料庫名稱、主機、密碼檔路徑或 SQL 原文。

## 4. 連線池與角色邊界

- 正式與測試連線一律使用 `PgSslMode::VerifyFull` 與 `scram-sha-256`。
- `statement_cache_capacity > 0` 時 `.after_release` 不可執行 `DEALLOCATE ALL`，以免與 `sqlx` 預編譯快取失步。
- 計算資料庫總連線預算時須乘上副本數 `FERRUM_DB_INSTANCES`，並保留管理與遷移連線額度。
