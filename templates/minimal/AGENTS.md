# FerrumCore Minimal 開發規範（Codex / Antigravity）

本專案是 FerrumCore `minimal` 匯出範本，定位為純記憶體／無外部資料庫的精簡 JSON API 服務。此範本不編入 `postgres`、`auth`、`redis`、`jwt`、`http2` 等選配能力。

## AI 代理人開發指引

開始修改程式前，請先依任務載入專案內建的開發 Skill（OpenAI Codex 與 Antigravity 皆自動探索 `.agents/skills/`）：

- 主入口：[`.agents/skills/ferrumcore-dev/SKILL.md`](./.agents/skills/ferrumcore-dev/SKILL.md)
- HTTP 端點、模組設定與 `TestService`：閱讀 `.agents/skills/ferrumcore-dev/references/module-and-http.md`
- 安全紅線與診斷碼排查：閱讀 `.agents/skills/ferrumcore-dev/references/security-and-pitfalls.md`

## 核心安全紅線

- **禁止不安全與 Panic**：`unsafe_code = "forbid"`；正式程式碼嚴禁 `unwrap()`、`expect()`、`panic!()`、`todo!()`、`unimplemented!()`、`unreachable!()` 或可能越界的切片索引。
- **預設拒絕授權**：每個 HTTP 端點必須經由 `EndpointDraft` 顯式呼叫 `.public()`、`.require_auth()` 或 `.require_scope("...")`。
- **嚴禁洩漏敏感資訊**：禁止將內部錯誤原文、檔案路徑、秘密或未受信任輸入原文寫入 RFC 9457 Problem JSON 或一般日誌；`garde` 驗證須透過 `validate_garde`／`ValidationErrors::from_garde` 白名單轉接。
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
```

若使用 `--features example`，須在 `config/default.toml`（或環境變數 `FERRUM__MODULES__EXAMPLE__ENABLED=true`）顯式啟用模組；回報結果時請誠實列出實際執行過的指令與輸出。
