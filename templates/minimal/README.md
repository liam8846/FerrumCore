# FerrumCore Minimal

適合純記憶體服務或輕量 JSON API 的精簡安全起點，使用 Rust 1.100.1。可於儲存庫內 `templates/minimal` 直接啟動，或在儲存庫根目錄執行 `cargo xtask template minimal ../my-service` 匯出為獨立專案（內含獨立 `framework/` 原始碼快照，無需依賴外部套件庫）。

## 驗證與啟動

在模板目錄執行：

```text
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
cargo test --locked --workspace --all-features
cargo run --locked -- --schema
cargo run --locked -- --check
cargo run --locked
```

預設僅接聽 `127.0.0.1:3000`，無需外部服務。可用 `--port 8080` 指定本機連接埠。請求 `GET /health/startup`、`GET /health/live` 與 `GET /health/ready` 應收到 `200`，按 Ctrl+C 會優雅排空並停止。

## 範例模組與開發慣例

執行 `cargo run --locked --features example`，並在 `config/default.toml` 將 `[modules.example]` 設為 `enabled = true`（或設定 `FERRUM__MODULES__EXAMPLE__ENABLED=true`）。設定優先順序由低至高為內建值、檔案、環境變數與命令列；只有檔案支援安全熱重載。

- 測試端點：`POST /api/v1/greet` 帶 `{"name":"小明"}` 回傳 `{"message":"你好，小明！"}`；驗證失敗回 `422`、停用回 `404`，皆採 RFC 9457 `application/problem+json`。
- 常用開發輔助：可用 `ctx.query_as::<T>()` 解析查詢參數、`Reply::created(...).with_header(ResponseHeader::Location, ...)` 附帶安全白名單標頭，以及 `ferrum_http::authenticator_fn` 實作認證。
- 預設僅限本機操作：拒絕未驗證 `Origin` 與壓縮輸入，單筆 JSON 上限 16 KiB，全域預設每秒補充 128 個名額（突發上限 256）。
- Lint 政策：保留 `unsafe_code = "forbid"`、`unwrap_used`/`expect_used`/`panic`/`indexing_slicing = "deny"` 等安全紅線，並放寬 `missing_docs`、`too_many_lines` 與 `cognitive_complexity` 限制。

## 授權

模板可選用 MIT 或 Apache-2.0（見根目錄 `LICENSE-MIT` 與 `LICENSE-APACHE`）。
