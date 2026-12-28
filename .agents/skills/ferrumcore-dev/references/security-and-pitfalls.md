# 安全紅線、規範上限與常見踩坑對照

## 1. `xtask/tests/standards.rs` 強制檢查規則

執行 `cargo test --locked -p xtask --test standards`（約 0.7 秒）即可驗證全部自有 `.rs` 檔：

| 規則 | 要求 |
| --- | --- |
| `FC-RST-001` | 僅允許 `///` 與 `//!` 文件註解；**嚴禁** `//`、`/* */`、`/** */`、`/*! */`、`////` |
| `FC-SAF-001` | 嚴禁 `unsafe`；每個 crate 與 binary 根部須宣告 `#![forbid(unsafe_code)]` |
| `FC-CPL-001` | 單檔有效程式碼行數 ≤ 600（建議 ≤ 400） |
| `FC-CPL-002` | 單函式程式碼行數 ≤ 80（建議 ≤ 40） |
| `FC-CPL-003` | 控制流程巢狀深度 ≤ 5 層（建議 ≤ 3 層） |
| `FC-CPL-004` | 函式參數數量（不含 `self`）≤ 7 個（建議 ≤ 4 個） |
| `FC-CPL-005` | 泛型參數數量 ≤ 5 個（建議 ≤ 3 個） |
| Clippy | 正式碼禁止 `unwrap`、`expect`、`panic!`、`todo!`、`unimplemented!`、`unreachable!`、切片索引、`await_holding_lock`、認知複雜度 > 25 |

> 測試程式碼（`#[cfg(test)]`、`tests/`）僅額外允許標準斷言巨集與附明確訊息的 `expect("原因")`。

## 2. 依賴隔離與 Feature 邊界

- `ferrumcore-error` 與 `ferrumcore-kernel` **絕不可**依賴 Tokio、HTTP 或資料庫。
- `ferrumcore-http/test-support` **僅能**放在 `[dev-dependencies]`，嚴禁加入任何正式 crate 或 binary 的 `[dependencies]`。
- 新增 `Cargo.toml` feature 時，須同步確認 `xtask/src/graph/isolation.rs` 與 `xtask/src/graph/isolation/features.rs` 的功能矩陣。
- 新增正式第三方依賴、Git 依賴或放寬 `deny.toml` 白名單前須先取得使用者確認。

## 3. HTTP 與認證安全邊界

- 啟用 Cookie 路由時：`http.cookies_enabled = true`、`http.allowed_hosts` 包含對外主機、`http.trusted_proxies` 僅含實際反代對端；非安全方法須附核准 `Origin` 與 `X-CSRF-Protection: 1`。
- 啟用 JWT 或內網 HTTP/2 時：`http.trusted_proxies` 禁止空清單或涵蓋整個 IPv4/IPv6 空間。
- `CORS` 禁止 `*`，僅允許明確 HTTPS 來源（或受控本機開發來源）。
- 回應標頭由閘道統一注入安全標頭並移除 `Server` 標頭，業務端僅可使用 `ResponseHeader` 四個白名單標頭。

## 4. 常見 `--check` 與 `migrator` 診斷排除表

| 錯誤碼／訊息 | 常見原因與處理方式 |
| --- | --- |
| `runtime.module.not_compiled` | `config/default.toml` 設了 `enabled = true`，但編譯時漏加對應 Cargo Feature |
| `server.invalid_route`（`ModulePrefixMismatch`） | `endpoint.id()` 點號前綴與所屬 `ModuleDescriptor.id()` 不符 |
| `server.invalid_route`（`MissingAuthenticator`） | 登錄了 `.require_auth()` / `.require_scope(...)` 端點但未安裝驗證器 |
| `server.invalid_route`（`CookiesDisabled`） | 端點宣告 `CookiePolicy` 但 `http.cookies_enabled = false` |
| `server.invalid_route`（`NestedConfigure`） | 在 `Application::configure` 回呼內再次呼叫 `.configure(...)` |
| `server.invalid_route`（`InvalidContract`） | OpenAPI 描述型別與 handler 不符、`post_empty` 誤用 `describe`，或 `SuccessStatus`／模型無效 |
| `config.invalid_document` | 模組設定含未知欄位（`deny_unknown_fields`）或型別不符 |
| `config.invalid_value` | 模組設定值未通過領域驗證（會顯示安全欄位名稱與規則碼） |
| `migrator.invalid_command` | 須單獨傳入 `--plan`、`--check` 或 `--apply` |
| `postgres.missing_env` / `postgres.invalid_password_file` | 缺少必要的 `FERRUM_DB_*` 環境變數，或密碼檔含多行／控制字元／symlink |
| `migration.unsupported` | 遷移 SQL 含多語句、註解、`CONCURRENTLY` 或觸及 `ferrum_meta` |

## 5. 同步維護提醒

- 變更 `crates/` 共享契約、設定格式、啟動行為或 `apps/server`、`apps/migrator` 時，務必同步更新 `templates/minimal`、`templates/standard` 與 `xtask/src/template.rs`。
- 本機執行 `cargo xtask templates` 時，請於較短路徑（如倉庫根目錄）執行，避免超過 Windows 260 字元路徑上限。
