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

## Cookie Session 與混合模式

Cookie 預設停用。以 `Endpoint::with_cookie_policy` 宣告各端點可讀、可寫及主要驗證的 `CookieName`，並透過 `Application::cookie_authenticator` 註冊驗證器。純 Cookie Session 以 Cookie 驗證日常 API。混合模式保留短期 Bearer，並在登入、更新和登出端點處理 Refresh Cookie。登入、儲存、期限、輪替和撤銷由應用管理。

設定 `http.cookies_enabled = true`，讓 `http.allowed_hosts` 包含外部主機名稱，並將實際反代對端列入 `http.trusted_proxies`。由同一 HTTPS 來源提供前端與 `/api/*`。本機也使用 HTTPS 反代及受信任的開發 CA，例如讓本機 Caddy 提供 `https://localhost` 並轉送完整 Host。跨來源須設定明確的 HTTPS `http.allowed_origins` 與 `http.allow_credentials = true`，且前端須使用 `credentials: "include"`。跨站另需設定 `http.cookie_same_site = "none"`，實際傳送仍受瀏覽器的第三方 Cookie 政策約束。

Cookie 路由的非安全方法，包括首次登入，須攜帶核准的 `Origin` 與 `X-CSRF-Protection: 1`。透過 `Reply::with_cookie` 或 `Reply::clear_cookie` 回傳變更。反代須原樣轉送每筆 `Set-Cookie` 與 `Cache-Control: no-store`。可使用 `--check` 驗證設定。

minimal 不編入 PostgreSQL 或內建認證服務，啟用 `[modules.auth]` 時拒絕啟動。可使用 `CookieAuthenticator::authenticate_with_context` 將父請求的截止時間與取消通知交給自訂驗證器。需要內建帳號及工作階段儲存時請採用 standard。

此模板未提供 redis、jwt 或 http2 的應用層 Feature。預設使用 HTTP/1.1，不需要額外秘密或外部服務。若需要上述整合，請使用 standard。
