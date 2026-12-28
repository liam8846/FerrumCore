---
name: ferrumcore-dev
description: >-
  Guides development in FerrumCore repositories and exported minimal/standard
  projects. Use when adding or modifying business modules, HTTP endpoints,
  typed module config with hot reload, PostgreSQL transactions or migrations,
  OpenAPI contracts, TestService integration tests, or running xtask checks.
---

# FerrumCore 開發指南（Codex / Antigravity 共用）

本 Skill 直接內建於專案目錄 `.agents/skills/ferrumcore-dev/`（無須全域安裝），同時支援 **OpenAI Codex** 與 **Antigravity** 自動探索。使用 `cargo xtask template <minimal|standard> <dest>` 匯出獨立專案時，會同步打包範本專屬的根目錄 `AGENTS.md` 與整套 `.agents/skills/ferrumcore-dev/`。

在 FerrumCore 工作區或匯出的 `minimal` / `standard` 專案中進行開發時，先閱讀專案根目錄的 `AGENTS.md`（若存在）並遵循下列速查索引、標準工作流程與安全紅線。

## 漸進式參考文件

依當前任務按需閱讀對應參考檔，不需一次全部載入：

- 新增業務模組、HTTP 端點、`with_typed_config`、路徑／查詢參數、`garde` 驗證、OpenAPI 或 `TestService` 測試：
  閱讀 [references/module-and-http.md](./references/module-and-http.md)
- 新增 PostgreSQL 交易／查詢、單語句 DDL 遷移、`GRANT` 權限、離線 `.sqlx` 快取或 `migrator` 接線：
  閱讀 [references/database-and-migration.md](./references/database-and-migration.md)
- 檢查安全紅線、程式碼規範上限（`standards.rs`）、常見 `--check`／`migrator` 診斷碼與 `xtask` 踩坑排除：
  閱讀 [references/security-and-pitfalls.md](./references/security-and-pitfalls.md)

## API 與 CLI 速查索引（Brief Index）

先查表確認既有公開契約，避免臆測簽章或重複造輪子：

| 領域 / Crate | 核心公開符號與用法 | 參考文件 |
| --- | --- | --- |
| HTTP 端點與授權（`ferrumcore-http`） | `Endpoint::get` / `post` / `put` / `patch` / `delete` / `post_empty` → `EndpointDraft::public()` / `require_auth()` / `require_scope("...")` / `with_cookie_policy(...)` / `with_jwt_scope("...")` / `with_success_status(...)` | [module-and-http.md](./references/module-and-http.md) |
| 請求與回應（`ferrumcore-http`） | `RequestContext::param` / `param_parse::<T>` / `query_as::<T>` / `query_parse::<T>` / `module_config::<T>` / `principal` / `mark_mutation` / `lifetime`；`Reply::ok` / `created` / `no_content` / `with_header` / `with_cookie` / `clear_cookie` | [module-and-http.md](./references/module-and-http.md) |
| 模組與啟動（`ferrumcore-http`） | `ModuleBundle::with_typed_config`、`Application::configure` / `maintenance` / `authenticator` / `cookie_authenticator`、`bootstrap` / `bootstrap_with_plan` | [module-and-http.md](./references/module-and-http.md) |
| 驗證與錯誤（`ferrumcore-validation`、`ferrumcore-error`） | `validate_garde`、`ValidationErrors::from_garde`、`error_code!("...")` | [module-and-http.md](./references/module-and-http.md) |
| 記憶體內整合測試（`ferrumcore-http` `test-support`，僅限 `[dev-dependencies]`） | `TestService`、`TestRequest`、`TestResponse` | [module-and-http.md](./references/module-and-http.md) |
| 資料庫與遷移（`ferrumcore-db-postgres`、`ferrumcore-migration`） | `Database::read_with_deadline`、`write_with_deadline`、`write_with_isolation_and_deadline`、`MigrationSet` | [database-and-migration.md](./references/database-and-migration.md) |
| 常用 CLI | 服務 `--schema` / `--check` / `--openapi`；遷移 `migrator --plan` / `--apply` / `--check`；工作區 `cargo xtask new-module <name>` / `template <minimal\|standard> <dest>` | [security-and-pitfalls.md](./references/security-and-pitfalls.md) |

## 標準開發流程

1. **先盤點範圍與既有契約**：確認變更屬於 `apps/server`、業務模組（`modules/<name>`）、核心 crate（`crates/*`），以及是否需同步 `templates/minimal`、`templates/standard` 與 `xtask/src/template.rs`。
2. **選配與預設拒絕**：
   - 新業務模組在根工作區可先執行 `cargo xtask new-module <name>` 建立骨架（匯出專案手動建立於 `modules/<name>`）。
   - 所有端點**必須**經由 `EndpointDraft` 顯式呼叫 `.public()`、`.require_auth()` 或 `.require_scope("...")` 才可註冊。
   - 模組在 `config/default.toml` 預設 `enabled = false`，並由 Cargo Feature 控制是否編入。
3. **實作與測試**：
   - 驗證失敗一律透過 `ValidationErrors`（`garde` 轉接使用 `validate_garde` / `ValidationErrors::from_garde` 白名單映射，絕不透傳原文）。
   - 寫入操作於送出前呼叫 `ctx.mark_mutation(error_code!("..."))`，並傳遞 `ctx.lifetime().deadline()`。
   - 在 `[dev-dependencies]` 啟用 `ferrumcore-http` 的 `test-support` feature，使用 `TestService`／`TestRequest`／`TestResponse` 進行走完整安全管線的記憶體內測試。**禁止**將 `test-support` 加入正式 `[dependencies]`。
4. **依影響範圍執行驗證**：
   - 開發過程快速回饋圈：
     ```text
     cargo test --locked -p <受影響 crate> --all-features
     cargo test --locked -p xtask --test standards
     cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
     ```
   - 交付／提交前完整驗證（根工作區）：
     ```text
     cargo xtask fmt
     cargo xtask check
     cargo xtask lint
     cargo xtask test
     cargo xtask docs
     cargo xtask contracts
     cargo xtask templates
     cargo xtask postgres-build
     ```
   - 匯出專案（無 `xtask`）：執行 `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`、`cargo test --locked --workspace --all-features`、`cargo run --locked -- --check`。

## 絕對紅線速查

- 自有 Rust 檔案**只允許 `///` 與 `//!` 文件註解**，嚴禁 `//` 或 `/* */` 註解（包含測試與 `xtask`）。
- 嚴禁 `unsafe`（根部須宣告 `#![forbid(unsafe_code)]`）；正式程式碼嚴禁 `unwrap()`、`expect()`、`panic!()`、`todo!()`、`unimplemented!()`、`unreachable!()` 或可能越界的切片索引。
- 所有公開項目須附繁體中文 Rustdoc，重要公開函式附可執行 doctest。
- 單檔有效程式碼 ≤ 600 行（建議 ≤ 400）、單函式 ≤ 80 行（建議 ≤ 40）、巢狀 ≤ 5 層、參數 ≤ 7 個、泛型 ≤ 5 個、認知複雜度 ≤ 25。
- 絕不把內部錯誤原文、SQL、檔案路徑、秘密或未受信任輸入寫入對外 HTTP Problem JSON 或一般日誌。
- 未經明確授權，不執行 `git commit`、`git push` 或修改正式版本號與發布設定。
