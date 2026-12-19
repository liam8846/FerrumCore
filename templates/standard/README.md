# FerrumCore Standard

面向正式環境的模組化安全後端起點，使用 Rust 1.100.1。在儲存庫根目錄執行 `cargo xtask template standard ../my-service` 即可匯出完全獨立的新專案目錄（內含 `framework/` 原始碼快照、SQLx 離線查詢資料與 `Cargo.lock`，無需外部套件庫）。

## 預設啟動

```text
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
cargo test --locked --workspace --all-features
cargo run --locked -- --schema
cargo run --locked -- --check
cargo run --locked
```

服務預設接聽 `127.0.0.1:3000`，免資料庫即可啟動。以 `GET` 檢查 `/health/startup`、`/health/live` 與 `/health/ready`，按 Ctrl+C 會依期限排空並關閉。

## 選配能力與常用 API

執行 `cargo run --locked --features example,metrics,openapi,postgres` 編入全部選配：

- **業務模組與熱重載**：在 `config/default.toml` 的 `[modules.example]` 設定 `enabled = true`（或環境變數 `FERRUM__MODULES__EXAMPLE__ENABLED=true`），支援 `greeting_prefix` 檔案熱重載與失敗自動回退。端點可透過 `RequestContext` 存取 `query_as::<T>()`、`query_parse::<T>()`、`principal()` 與 `module_config::<T>()`，並透過 `Reply::created(...).with_header(ResponseHeader::Location, ...)` 回傳受控標頭；身分驗證可使用 `ferrum_http::authenticator_fn` 搭配 `headers.bearer_token()` 與 `Endpoint::require_scope(...)`。
- **OpenAPI 3.1 契約匯出**：執行 `cargo run --locked --features example,openapi -- --openapi` 匯出目前啟用路由契約。
- **Prometheus 指標**：
  - `FERRUM_METRICS=http`（預設綁定 `127.0.0.1:9090`，可用 `FERRUM_METRICS_BIND` 指定內網位址且拒絕 `0.0.0.0`）提供獨立內網 `GET /metrics` 拉取端點。
  - `FERRUM_METRICS=stdout` 於正常停機時輸出指標快照至標準輸出。
- **Lint 政策**：模板區保留全部安全與不可 Panic 紅線（`unsafe_code = "forbid"`、`unwrap_used`/`expect_used`/`panic`/`indexing_slicing = "deny"`），並放寬 `missing_docs`、`too_many_lines`、`cognitive_complexity` 以利業務開發。

## PostgreSQL 16–18

未設定 `FERRUM_DB_HOST` 時預設連線至 `127.0.0.1`。資料庫須啟用 TLS 1.2+ 與 `scram-sha-256` 驗證，CA 憑證須符合主機 SAN。設定 `FERRUM_DB_PORT`、`FERRUM_DB_NAME`、`FERRUM_DB_CA_FILE`，並分離 `ferrum_migrator`（擁有資料庫）與 `ferrum_service`（僅具 `CONNECT` 與應用資料表權限）。密碼檔置於儲存庫外。

選配連線池與多副本預算環境變數：

- `FERRUM_DB_MAX_CONNECTIONS`、`FERRUM_DB_MAX_WAITERS`
- `FERRUM_DB_ACQUIRE_TIMEOUT_MS`、`FERRUM_DB_OPERATION_TIMEOUT_MS`
- `FERRUM_DB_INSTANCES`（副本數 1–1024）、`FERRUM_DB_STATEMENT_CACHE`（0–512）

1. 遷移程序設定 `FERRUM_DB_MIGRATOR_PASSWORD_FILE`，執行 `cargo run --locked -p ferrumcore-migrator -- --plan`、`--apply` 與 `--check`。遷移支援單條 DDL 以及 `CREATE [OR REPLACE] FUNCTION ... $$ BEGIN ... END; $$`（含 `$tag$`）。
2. 服務程序提供 `FERRUM_DB_SERVICE_PASSWORD_FILE`，指定 `FERRUM_POSTGRES=required`，先執行 `--check` 驗證再啟動。

## Caddy 反向代理部署

搭配 [deploy/Caddyfile](deploy/Caddyfile) 與 [config/caddy.toml.example](config/caddy.toml.example) 於邊緣層終止公開 HTTPS TLS、封鎖 `/health/*` 外露並加上安全標頭；部署時設定 `$FERRUM_DOMAIN`、`$FERRUM_UPSTREAM`（預設 `127.0.0.1:3000`）與 `$FERRUM_HEALTH_HOST`。

## 授權

模板可選用 MIT 或 Apache-2.0（見根目錄 `LICENSE-MIT` 與 `LICENSE-APACHE`）。

## Cookie Session 與混合模式

Cookie 預設停用。以 `Endpoint::with_cookie_policy` 宣告各端點可讀、可寫及主要驗證的 `CookieName`，並透過 `Application::cookie_authenticator` 註冊驗證器。純 Cookie Session 以 Cookie 驗證日常 API。混合模式保留短期 Bearer，並在登入、更新和登出端點處理 Refresh Cookie。登入、儲存、期限、輪替和撤銷由應用管理。

設定 `http.cookies_enabled = true`，讓 `http.allowed_hosts` 包含外部主機名稱，並將實際反代對端列入 `http.trusted_proxies`。由同一 HTTPS 來源提供前端與 `/api/*`。本機也使用 HTTPS 反代及受信任的開發 CA，例如讓本機 Caddy 提供 `https://localhost` 並轉送完整 Host。跨來源須設定明確的 HTTPS `http.allowed_origins` 與 `http.allow_credentials = true`，且前端須使用 `credentials: "include"`。跨站另需設定 `http.cookie_same_site = "none"`，實際傳送仍受瀏覽器的第三方 Cookie 政策約束。

Cookie 路由的非安全方法，包括首次登入，須攜帶核准的 `Origin` 與 `X-CSRF-Protection: 1`。透過 `Reply::with_cookie` 或 `Reply::clear_cookie` 回傳變更。反代須原樣轉送每筆 `Set-Cookie` 與 `Cache-Control: no-store`。可使用 `--check` 驗證設定。
