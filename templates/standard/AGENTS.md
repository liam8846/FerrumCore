# FerrumCore Standard 開發規範（Codex / Antigravity）

本專案是 FerrumCore `standard` 匯出範本，提供選配 `example`、`postgres`、`auth`、`jwt`、`redis`、`http2`、`metrics`、`openapi`，並內含 `apps/migrator` 與 `deploy/Caddyfile` 反向代理範本。

## AI 代理人開發指引

開始修改程式前，請先依任務載入專案內建的開發 Skill（OpenAI Codex 與 Antigravity 皆自動探索 `.agents/skills/`）：

- 主入口：[`.agents/skills/ferrumcore-dev/SKILL.md`](./.agents/skills/ferrumcore-dev/SKILL.md)
- HTTP 端點、模組設定與 `TestService`：閱讀 `.agents/skills/ferrumcore-dev/references/module-and-http.md`
- PostgreSQL 交易、遷移與 `.sqlx` 離線快取：閱讀 `.agents/skills/ferrumcore-dev/references/database-and-migration.md`
- 安全紅線與診斷碼排查：閱讀 `.agents/skills/ferrumcore-dev/references/security-and-pitfalls.md`

## 核心安全紅線

- **禁止不安全與 Panic**：`unsafe_code = "forbid"`；正式程式碼嚴禁 `unwrap()`、`expect()`、`panic!()`、`todo!()`、`unimplemented!()`、`unreachable!()` 或可能越界的切片索引。
- **預設拒絕授權**：每個 HTTP 端點必須經由 `EndpointDraft` 顯式呼叫 `.public()`、`.require_auth()` 或 `.require_scope("...")`；寫入端點須於送出前呼叫 `ctx.mark_mutation(...)` 並傳遞 `ctx.lifetime().deadline()`。
- **嚴禁洩漏敏感資訊**：禁止將內部錯誤原文、SQL、檔案路徑、秘密或未受信任輸入原文寫入 RFC 9457 Problem JSON 或一般日誌；`garde` 驗證須透過 `validate_garde`／`ValidationErrors::from_garde` 白名單轉接。
- **PostgreSQL 角色與遷移邊界**：連線必須維持 TLS `VerifyFull` 與 `ferrum_service`／`ferrum_migrator` 角色分離；遷移 SQL 必須通過單語句 DDL 白名單驗證，禁止觸及 `ferrum_meta` 系統表；更新 SQL 查詢後須同步維護離線 `.sqlx` 快取。
- **邊緣與 Cookie／JWT 邊界**：反向代理（`deploy/Caddyfile`）須封鎖 `/health/*` 外露；Cookie 與 JWT 僅在受信任代理確認 HTTPS 後啟用，不可放寬 `http.trusted_proxies` 或 `http.allowed_hosts`。
- **測試工具隔離**：`ferrumcore-http` 的 `test-support` feature 僅能放在 `[dev-dependencies]`，禁止加入正式 `[dependencies]`。
- **Lint 政策**：保留上述全部安全紅線與 `correctness`、`suspicious`、`complexity`、`perf`、`style` 拒絕規則；業務層放寬 `missing_docs`、`too_many_lines` 與 `cognitive_complexity`。

## 標準驗證指令

在專案根目錄執行：

```text
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
cargo test --locked --workspace --all-features
cargo run --locked -- --check
cargo run --locked --features example,openapi -- --openapi
```

備齊 PostgreSQL TLS 與角色環境變數時，另可驗證遷移工具：

```text
cargo run --locked -p ferrumcore-migrator -- --plan
```

回報結果時請誠實列出實際執行過的指令與輸出，未執行的項目須明確註明。
