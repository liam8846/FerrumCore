# FerrumCore

[![主分支 CI](https://github.com/liam8846/FerrumCore/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/liam8846/FerrumCore/actions/workflows/ci.yml)
[![Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1-CE422B?logo=rust)](rust-toolchain.toml)
[![PostgreSQL 16–18](https://img.shields.io/badge/PostgreSQL-16%E2%80%9318-4169E1?logo=postgresql&logoColor=white)](crates/db-postgres/README.md)
[![授權 MIT 或 Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-287745)](#授權)

**安全優先的 Rust 模組化後端模板**

預設只監聽 `127.0.0.1:3000`，開發第一個 JSON API 無須外部服務。需要身分驗證時，可選用 PostgreSQL 工作階段、JWT，或讓同一端點接受其中一種憑證。部署多個副本時，可用 Redis 共用限流額度，並由 Caddy 終止公開 HTTPS。

[架構](#系統架構與技術棧) · [目錄](#目錄結構) · [前置需求](#前置需求) · [環境變數](#環境變數設定) · [資料庫初始化](#啟動相依服務與資料庫初始化) · [啟動](#啟動應用程式) · [API 與測試](#api-文件與測試) · [遷移](#資料庫變更規範) · [部署](#部署與維運)

## 系統架構與技術棧

```mermaid
flowchart LR
    Client["API 用戶端"] -->|HTTPS| Caddy["Caddy · 選配"]
    Caddy -->|"預設 HTTP/1.1 或選配 h2c"| Server["FerrumCore 服務副本"]
    Local["本機開發"] -->|"127.0.0.1:3000"| Server
    Server -->|"跨副本限流"| Redis[("Redis · TLS")]
    Server -->|"JWT 驗章與授權"| Policy["本機公鑰與有效權杖清單"]
    Server --> Modules["業務模組 · example / auth"]
    Modules -->|"SQLx · 業務資料與工作階段"| Postgres[("PostgreSQL")]
    Migrator["獨立遷移程序"] -->|"遷移角色"| Postgres
    Prometheus["Prometheus"] -->|"內網 /metrics · 選配"| Server
```

本機開發可直接連到服務。圖中的 Caddy、Redis、JWT 政策檔、PostgreSQL 與 Prometheus 都是選配，遷移程序只在管理資料庫結構時執行。

| 層級 | 技術與職責 |
| --- | --- |
| 核心契約 | Rust 2024、`ferrumcore-kernel` 與 `ferrumcore-error` 定義模組與錯誤契約。統一入口套件為 `ferrumcore`，匯入名稱為 `ferrum`。 |
| HTTP 與執行環境 | Tokio、Axum、Hyper、Tower 處理請求、併發限制與 RFC 9457 錯誤回應。受控內網可選用 [HTTP/2](crates/http/README.md)。 |
| 限流 | Caddy 與後端各自計數。[Redis](crates/redis/README.md) 可讓副本共用來源與登入額度。啟用的共用額度在 Redis 故障時回傳 503。 |
| 身分驗證 | [auth](modules/auth/README.md) 透過 PostgreSQL 管理 Cookie Session。[JWT](crates/jwt/README.md) 使用本機公鑰驗章，並逐次查核有效權杖與權限。 |
| 業務模組 | `modules/` 下的獨立 crate 封裝業務邏輯。Cargo Feature 決定是否編入，`[modules.<name>]` 決定是否啟用。 |
| 資料與維運 | 選配 SQLx／PostgreSQL 16–18、Utoipa／OpenAPI 3.1、Prometheus、Caddy。結構化日誌採用 `tracing`。 |

| 使用方式 | 適用情境 |
| --- | --- |
| **直接使用本倉庫** | 使用 `apps/server` 開發，並取得完整的 `cargo xtask` 工具，包括 `new-module` 與 `dev-db`。 |
| **匯出 Minimal** | 輕量 JSON API、純記憶體服務。詳見 [Minimal 模板](templates/minimal/README.md)。 |
| **匯出 Standard** | 可選用 PostgreSQL、遷移、auth、OpenAPI、Prometheus、Caddy，以及 [Redis、JWT 與內網 HTTP/2](#第二階段選配功能)。詳見 [Standard 模板](templates/standard/README.md)。 |

## 目錄結構

```text
FerrumCore/
├── apps/
│   ├── server/          HTTP 服務入口與功能組裝
│   └── migrator/        PostgreSQL 遷移命令
├── crates/              核心契約、HTTP、設定、執行環境與選配基礎設施
├── modules/
│   ├── auth/            本機帳密、工作階段與遷移檔
│   └── example/         問候範例、領域驗證與遷移檔
├── config/              預設設定與 Caddy 搭配範例
├── deploy/              Caddyfile 與容器映像建置定義
├── templates/           Minimal 與 Standard 匯出來源
├── tests/postgres/      隔離 PostgreSQL TLS 整合測試
├── xtask/               開發、驗證、匯出與發布預演指令
└── .github/workflows/   持續整合流程
```

## 前置需求

| 使用情境 | 需要安裝 |
| --- | --- |
| 本機開發 | Git、Rustup，以及平台的原生連結工具。Windows MSVC 工具鏈需備 MSVC 建置工具。 |
| 固定 Rust 工具鏈 | Rust Stable **1.100.1**、Rustfmt、Clippy，由 [rust-toolchain.toml](rust-toolchain.toml) 指定。 |
| 本機 PostgreSQL 與容器整合測試 | 可用的 Docker 引擎，以及可從 `PATH` 呼叫的 OpenSSL。若要以命令列執行資料庫授權 SQL，可使用 `psql`。 |
| 完整工作區驗證 | 另備 `cargo-hack`、`cargo-deny` 與 Gitleaks。 |
| 反向代理與監控 | 使用對應功能時準備 Caddy 與 Prometheus。 |

在倉庫根目錄執行 `cargo xtask doctor`，確認 Rust、Cargo、Rustfmt 和 Clippy。

## 環境變數設定

應用程式由目前工作目錄讀取 [config/default.toml](config/default.toml)。設定優先順序由低至高為內建預設、TOML、環境變數、命令列（例如 `--port`）。`FERRUM__` 開頭的變數以雙底線表示巢狀欄位。PostgreSQL 與指標模式使用各自的 `FERRUM_*` 變數。

| 變數 | 用途與預設 |
| --- | --- |
| `FERRUM__HTTP__BIND`、`FERRUM__HTTP__PORT` | 後端監聽位址與連接埠。預設為 `127.0.0.1:3000`。 |
| `FERRUM__MODULES__EXAMPLE__ENABLED` | 設為 `true` 啟用問候範例，須同時編入 `example` feature。預設停用。 |
| `FERRUM_POSTGRES` | 設為 `required` 時使用 PostgreSQL，須編入 `postgres` feature。預設為 `off`。 |
| `FERRUM_DB_HOST`、`FERRUM_DB_PORT`、`FERRUM_DB_NAME` | PostgreSQL 主機、連接埠與資料庫。主機預設為 `127.0.0.1`，其餘由部署環境提供。 |
| `FERRUM_DB_CA_FILE` | 驗證 PostgreSQL TLS 憑證的 CA 檔案路徑。資料庫主機名稱或 IP 須符合伺服器憑證的 SAN。 |
| `FERRUM_DB_SERVICE_PASSWORD_FILE`、`FERRUM_DB_MIGRATOR_PASSWORD_FILE` | 分別供應用程式與遷移程序使用的單行密碼檔路徑。正式環境分開提供，密碼檔置於版本庫外。 |
| `FERRUM_DB_MAX_CONNECTIONS`、`FERRUM_DB_MAX_WAITERS`、`FERRUM_DB_INSTANCES` | 每個副本的連線池與等待上限，以及計算資料庫總連線預算所用的副本數。 |
| `FERRUM_DB_ACQUIRE_TIMEOUT_MS`、`FERRUM_DB_OPERATION_TIMEOUT_MS`、`FERRUM_DB_STATEMENT_CACHE` | 取用連線與操作期限（毫秒），以及陳述式快取容量。 |
| `FERRUM_METRICS`、`FERRUM_METRICS_BIND` | 模式為 `off`（預設）、`http` 或 `stdout`。啟用時需編入 `metrics`，HTTP 模式預設監聽 `127.0.0.1:9090`。 |
| `FERRUM_JWT_DIRECTORY` | 啟用 JWT 時指定受控絕對目錄，內含對應世代的公鑰政策檔與 `active.json`。 |
| `FERRUM_REDIS_HOST`、`FERRUM_REDIS_PORT`、`FERRUM_REDIS_USER`、`FERRUM_REDIS_CA_FILE`、`FERRUM_REDIS_PASSWORD_FILE` | 啟用 Redis 時提供 TLS 連線與 ACL 身分。共用配額另需 `FERRUM_REDIS_RUN_ID` 與 `FERRUM_REDIS_EPOCH`，詳見 [Redis 設定](crates/redis/README.md)。 |

反向代理使用的 `allowed_hosts`、`trusted_proxies` 與 CORS 來源白名單可在 TOML 設定。設定範例見 [config/caddy.toml.example](config/caddy.toml.example)。

### 選配本機帳密與 Session

伺服器使用 `--features auth` 及 `FERRUM_POSTGRES=required`。請先用遷移工具的 `--no-default-features --features auth-storage -- --plan` 核對計畫。若已部署 example，兩端的 Feature 都須一併包含 `example`。使用分離的遷移角色完成遷移，再以服務角色執行 `--check`。沒有預設帳號或公開註冊端點。

在既有 `[http]` 啟用 `cookies_enabled`、設定可信反代與正確主機，保留 `cookie_same_site = "strict"`。在 `[modules.auth]` 設定 `enabled = true`、`concurrency = 2`，並以 `blocked_sha256` 字串陣列提供非空的本機弱密碼清單，每項為 64 字元小寫十六進位 SHA-256 摘要。所有來源與帳號共用有界 Argon2 工作許可，無空位時拒絕。整份 TOML 限 64 KiB。啟停與變更認證設定須重啟。未編入或依賴不完整時拒絕啟動。

所有端點都要求可信 HTTPS。POST 請用 `application/json` 並傳送符合政策的 `Origin` 及 `X-CSRF-Protection: 1`。登入由每個程序按來源 IP 再限流，每秒補一枚、突發五次，最多記錄 16,384 個來源。

| 操作 | 行為 |
| --- | --- |
| `POST /api/auth/login` | JSON 欄位 `username`、`password`。成功後寫入 `__Host-session`。 |
| `GET /api/auth/me` | 回傳 `subject` 與 `scopes`，不含登入名稱或憑證。 |
| `POST /api/auth/renew` | 傳送 `{}`。輪替並保留原絕對期限。並行失敗不清除 Cookie。 |
| `POST /api/auth/logout` | 傳送 `{}`。撤銷當前工作階段並清除 Cookie，已失效或缺少 Cookie 也可清除。 |
| `POST /api/auth/logout-all` | 傳送 `{}`。驗證後撤銷該帳號所有工作階段並清除 Cookie。 |

Cookie 使用 32 位元組安全亂數的小寫十六進位編碼，設定 `Path=/; Secure; HttpOnly` 且無 Domain。主庫只保存傳輸值的 SHA-256 摘要。工作階段閒置 30 分鐘或累計 12 小時失效。回應不包含憑證本文。冷卻中的錯誤帳密仍回覆 401 且不延長期限，正確帳密原子清除冷卻並建立工作階段；來源超額回覆 429，儲存或密碼工作容量不足回覆 503。失敗視窗不是密碼猜測限流器；若要加入帳號級跨來源限制，須先提供不受匿名限制控制的獨立 step-up 或復原憑證。

## Cookie Session 與混合模式

Cookie 預設停用。要加入 Cookie 路由，先請應用註冊 `Application::cookie_authenticator`，再透過 `Endpoint::with_cookie_policy` 宣告端點的 `CookieName`、驗證來源與讀寫權限。公開登入端點可只宣告寫入。純 Cookie Session 讓日常 API 驗證 Session Cookie。混合模式讓日常 API 沿用短期 Bearer，並只在登入、更新與登出端點處理 Refresh Cookie。可選用 [auth 模組](modules/auth/README.md) 的 PostgreSQL 工作階段與 Argon2id 登入流程，或自行實作驗證器。

啟用時設定 `http.cookies_enabled = true`，讓 `http.allowed_hosts` 包含外部主機名稱，並讓 `http.trusted_proxies` 只包含實際的反代對端。由同一個 HTTPS 來源提供前端與 `/api/*`。本機也使用 HTTPS 反代及受信任的開發 CA，例如讓本機 Caddy 提供 `https://localhost` 並保留原始 Host（包含非預設連接埠）。跨來源時明確設定 HTTPS `http.allowed_origins` 和 `http.allow_credentials = true`，前端使用 `credentials: "include"`。跨站部署另需 `http.cookie_same_site = "none"`，憑證能否傳送仍取決於瀏覽器的第三方 Cookie 政策。

Cookie 路由的非安全方法須帶有 `X-CSRF-Protection: 1` 和來自瀏覽器的核准 `Origin`。簽發及清除操作共用 `Secure`、`HttpOnly`、`Path=/`、`__Host-` 與 `SameSite`，每筆獨立送出。Cookie 回應強制 `Cache-Control: no-store`，反代應原樣轉送。設定範例中的安全預設可直接由 `--check` 驗證。

## 啟動相依服務與資料庫初始化

預設只需啟動應用程式。要驗證問候範例與 PostgreSQL 可同時啟用，請從倉庫根目錄建立本機開發資料庫。

```text
cargo xtask dev-db up
cargo xtask dev-db status
cargo xtask dev-db env
```

`dev-db up` 建立 PostgreSQL 18 TLS 容器，綁定 `127.0.0.1:54329`，初始化 `ferrum_dev` 與 `ferrum_migrator`、`ferrum_service` 兩個角色。請將 `dev-db env` 輸出中對應 PowerShell 或 POSIX shell 的設定帶入目前終端機，再依序執行。

```text
cargo run --locked -p ferrumcore-migrator -- --plan
cargo run --locked -p ferrumcore-migrator -- --apply
cargo run --locked -p ferrumcore-migrator -- --check
```

範例遷移會建立 schema 與資料表以示範結構版本管理。公開問候端點維持無狀態，不會寫入 PostgreSQL，也不應授予 `ferrum_service` 問候資料表權限。資料庫連線須使用 TLS `verify-full` 與開發環境產生的 CA。

曾依舊版說明授權的既有部署，應先確認沒有其他合法工作負載共用 `ferrum_service` 寫入此表，並以遞迴查詢檢查服務角色繼承的角色；不要為了移除問候權限而直接撤銷仍由其他功能使用的角色成員資格。

```sql
WITH RECURSIVE inherited_roles(oid) AS (
    SELECT oid FROM pg_roles WHERE rolname = 'ferrum_service'
    UNION
    SELECT membership.roleid
    FROM pg_auth_members AS membership
    JOIN inherited_roles ON inherited_roles.oid = membership.member
)
SELECT roles.rolname
FROM inherited_roles
JOIN pg_roles AS roles USING (oid)
ORDER BY roles.rolname;

SELECT
    has_schema_privilege('ferrum_service', 'ferrum_example', 'USAGE') AS schema_usage,
    has_table_privilege(
        'ferrum_service',
        'ferrum_example.greetings',
        'INSERT'
    ) AS greetings_insert;
```

確認相依性後，由物件擁有者或具相應權限的管理角色執行下列可重複套用的最小撤銷。這只移除直接授予 `ferrum_service` 的舊權限，不會刪除資料或改寫既有遷移校驗碼。

```sql
REVOKE INSERT ON TABLE ferrum_example.greetings FROM ferrum_service;
REVOKE USAGE ON SCHEMA ferrum_example FROM ferrum_service;
```

再次執行 `has_*_privilege` 查詢時兩欄都必須為 `false`。若仍為 `true`，權限可能來自繼承角色、`PUBLIC` 或物件所有權；應找出實際授權來源並完成相依性審查，不可盲目撤銷共用角色權限。

撤銷權限不會處理既有問候資料。管理者應依業務、法規、備份與還原需求決定保留期限，先用 `count(*)`、`min(created_at)`、`max(created_at)` 與 `pg_total_relation_size('ferrum_example.greetings')` 評估資料量，再於維護時段以有界批次清理核准的歷史資料。一般 `VACUUM` 只讓空間可由 PostgreSQL 重用；需要將空間歸還作業系統時，應另行評估會鎖表、重寫資料且需要額外磁碟空間的 `VACUUM FULL`。升級流程不會自動刪除歷史資料或執行儲存回收。

問候功能與交易失敗契約刻意分離：`cargo xtask stack` 只在可丟棄的測試資料庫啟動不監聽網路的 `commit_unknown_fixture`，暫時授予寫入權限以驗證 `db.commit_unknown` 後立即撤銷並移除該 fixture 建立的資料。這條測試限定路徑不會註冊到正式 server 或匯出的 standard template。

> `dev-db up` 會重建同名開發容器。`cargo xtask dev-db down` 會移除容器及本機產生的開發憑證與密碼檔。此環境適用於可重建的本機資料。

## 啟動應用程式

**預設服務**

```text
cargo run --locked -p ferrumcore-server -- --check
cargo run --locked -p ferrumcore-server
```

服務預設監聽 `127.0.0.1:3000`。開啟另一個終端機檢查就緒狀態。

```text
curl -fsS http://127.0.0.1:3000/health/ready
```

**啟用問候端點（PowerShell）**

```powershell
$env:FERRUM__MODULES__EXAMPLE__ENABLED = 'true'
cargo run --locked -p ferrumcore-server --features example
```

POSIX shell 使用 `export FERRUM__MODULES__EXAMPLE__ENABLED=true`。若已依上一節完成 PostgreSQL 初始化，保留 `dev-db env` 提供的設定，在設定檢查和啟動時都編入 `example,postgres`。

```text
cargo run --locked -p ferrumcore-server --features example,postgres -- --check
cargo run --locked -p ferrumcore-server --features example,postgres
```

**匯出獨立專案**

```text
cargo xtask template minimal ../my-minimal-service
cargo xtask template standard ../my-standard-service
```

請擇一執行並使用全新目標目錄。匯出後進入該目錄執行 `cargo run --locked -- --check` 與 `cargo run --locked`。兩種模板都帶有 `framework/` 原始碼快照。

## API 文件與測試

| 端點 | 用途 |
| --- | --- |
| `GET /health/startup` | 確認服務完成啟動。 |
| `GET /health/live` | 確認執行中的程序仍然存活。 |
| `GET /health/ready` | 確認可以接收流量。啟用 PostgreSQL 時，此探針也檢查遷移歷史相容性。 |
| `POST /api/v1/greet` | 啟用 `example` 後接收 JSON `{"name":"小明"}`，回傳 `{"message":"你好，小明！"}`。 |
| `GET /api/v1/jwt/me` | 啟用 `jwt` 後，以具備 `identity.read` 權限的 Bearer JWT 查詢身分。 |
| `GET /api/v1/identity/me` | 啟用 `jwt`、`auth`、Cookie 與 `modules.identity` 後，可使用 Session 或具備 `identity.read` 的 JWT。同時傳送 Authorization 與 Cookie 會遭拒絕。 |

服務啟動後，可從第二個 PowerShell 終端機送出請求。

```powershell
Invoke-RestMethod -Method Post -Uri 'http://127.0.0.1:3000/api/v1/greet' `
  -ContentType 'application/json; charset=utf-8' `
  -Body '{"name":"小明"}'
```

在設定中啟用 `example` 之後執行下列命令，把目前啟用的路由匯出為 OpenAPI 3.1 JSON。匯出可離線執行，不需啟動 HTTP 監聽或連線至資料庫。

```text
cargo run --locked -p ferrumcore-server --features example,openapi -- --openapi
```

| 指令 | 驗證範圍 |
| --- | --- |
| `cargo xtask contracts` | 驗證預設、範例與認證組合的 OpenAPI 契約，輸出至 `target/contracts/`。 |
| `cargo xtask lint` | 全功能工作區與未編入 PostgreSQL 的 Release 量測組合各執行一次 Clippy，警告均視為錯誤。 |
| `cargo xtask test` | 執行工作區預設與全功能測試，以及全功能 doctest。 |
| `cargo xtask postgres` | 啟動隔離的 TLS 容器，驗證 PostgreSQL、交易、權限與遷移。 |
| `cargo xtask templates` | 驗證兩種模板的格式、Clippy、功能組合、測試與依賴稽核。standard 另驗證未編入 PostgreSQL 的 Release 範例。 |
| `cargo xtask workspace-matrix` | 單獨執行 `check` 的工作區功能編譯矩陣，保留 `--depth 2` 與全部目標。 |
| `cargo xtask standard-matrix` | 單獨執行 `templates` 的 standard 完整功能編譯矩陣，包含範例模組與遷移工具。 |
| `cargo xtask quick -p ferrumcore-http` | 開發時指定一個工作區套件。檢查工作區格式與原始碼規範，執行該套件的全功能 Clippy、預設與全功能測試。 |
| `cargo xtask quick --affected` | 依相對於 HEAD 的已暫存、未暫存及未追蹤原始碼，納入工作區內所有反向依賴。涉及基礎契約、xtask、非 src 檔案或無法限定範圍時執行完整 verify。 |
| `cargo xtask verify` | 交付前執行完整工作區驗證。局部驗證不可取代此步驟。每一步的耗時寫入標準錯誤，標準輸出保留 JSONL。 |

CI 將 `verify` 分成 `ci-quality`、`ci-tests`、`ci-templates` 三組，所有平台與分組均須成功。完整入口功能矩陣另由 `cargo xtask facade-powerset` 執行。依賴圖檢查只在同一工作區、套件及目標內合併本地功能遞迴展開後等價的輸入。Cargo 仍負責解析實際相依關係，每一組原始輸入都會分別驗證隔離規則。

### 功能編譯矩陣

本機與 CI 使用 `cargo-hack 0.6.48` 的 `--partition`。每片在 `target/matrix/<workspace 或 standard>/<分片編號>` 內獨立建置。首次執行須各自編譯依賴，後續可重用 Cargo 建置結果。只有矩陣子程序設定 `CARGO_INCREMENTAL=0`，減少大量不同功能組合的增量編譯檔案。

預設每兩個可用邏輯處理器配置一片，至少一片，工作區上限兩片，standard 上限四片。記憶體或磁碟有限時，可設定環境變數 `FERRUM_MATRIX_WORKERS=1` 依序執行。可指定範圍為 1 至 4。分片數只影響排程，所有分片都必須成功，且各片列出的命令順序與總數須相符，每個索引均須恰好執行一次。無法判讀執行紀錄時驗證失敗。

## 資料庫變更規範

資料庫結構由獨立的 `ferrumcore-migrator` 管理。應用程式以 `ferrum_service` 存取資料，遷移程序以 `ferrum_migrator` 套用結構變更。連線使用 SQLx `PgSslMode::VerifyFull` 與 SCRAM-SHA-256。

1. 將 SQL 放在所屬模組的 `migrations/`，沿用遞增版本，例如 [`001_schema.sql`](modules/example/migrations/001_schema.sql) 與 [`002_greetings.sql`](modules/example/migrations/002_greetings.sql)。
2. 在模組的 `migrations()` 註冊版本、SQL 和相依版本。加入新模組時，把其計畫同時納入遷移入口與服務端的相容性檢查。
3. 依 [開發規範](AGENTS.md) 使用單一、白名單允許的 DDL 敘述，並使用明確的 schema 名稱。禁止串接多條敘述、提權、直接操作 `ferrum_meta` 或使用規範禁止的 `CONCURRENTLY`。
4. 保留已套用的遷移版本與檔案內容。修正結構時新增版本，避免已部署資料庫的歷史校驗碼失配。
5. 上線前先用 `--plan` 審查順序與 SHA-256 校驗碼，並透過 `cargo xtask postgres` 驗證。部署時由遷移程序執行 `--apply`，再以 `--check` 確認歷史相容。

## 部署與維運

### 建置與反向代理

在部署目標相容的環境，以明確的 Cargo Feature 建置 release 產物。以下命令建置問候範例服務及其遷移程序，並編入 PostgreSQL、Prometheus 與 OpenAPI。

```text
cargo build --locked --release -p ferrumcore-server --features example,postgres,metrics,openapi
cargo build --locked --release -p ferrumcore-migrator
```

部署自有模組時，請以實際需要的 Feature 建置，並同步調整遷移程序與服務端的遷移計畫。[容器 Dockerfile](deploy/Dockerfile) 接收以 `x86_64-unknown-linux-musl` 或 `aarch64-unknown-linux-musl` 建置的靜態 `ferrumcore-server` 與 `default.toml`，並以非 root 身分執行。[CI 建置腳本](.github/scripts/supply.sh) 分別驗證原生候選執行檔與容器執行檔，檢查容器的 ELF 連結資訊及物料清單，並用 Grype 阻擋高風險或重大漏洞。

基底映像以摘要固定。排程 CI 會重掃候選映像，讓未變更程式碼時新收錄的漏洞也能被發現。更新摘要時，請透過 PR 驗證 Linux x86_64 與 ARM64 的容器啟動、物料清單和弱點掃描，再更新部署使用的映像。

使用 [deploy/Caddyfile](deploy/Caddyfile) 終止公開 HTTPS。Caddy 將 `/api/*` 轉送至內網後端，於邊緣層封鎖 `/health/*` 與其他未匹配路由，並處理壓縮、本文大小限制及反代逾時。

| Caddy 變數 | 設定方式 |
| --- | --- |
| `FERRUM_DOMAIN` | 對外服務網域，須列於後端的 `http.allowed_hosts`。 |
| `FERRUM_UPSTREAM` | Caddy 能連到的後端位址，預設為 `127.0.0.1:3000`。 |
| `FERRUM_UPSTREAM_PROTOCOL` | 預設為 `1.1`。僅在後端啟用內網 HTTP/2 且使用專用監聽埠時設為 `h2c`。 |
| `FERRUM_HEALTH_HOST` | Caddy 內部檢查 `/health/ready` 時使用的 Host，須列於後端的 `http.allowed_hosts`。 |

設定 `http.trusted_proxies` 時，只納入實際 Caddy 對端的 IP 網段。正式環境開始接流量前，先執行設定檢查與內網就緒探針。

### 建置及驗證邊緣限流

從專案根目錄執行下列 PowerShell 指令。建置使用固定摘要的 Caddy 2.11.9 映像和 [mholt/caddy-ratelimit](https://github.com/mholt/caddy-ratelimit/tree/5625512f24f6f59d6f64fb3aafe5eecff0b286db)。官方預設執行檔缺少 `http.handlers.rate_limit`，無法直接載入此設定。

```powershell
docker build -f deploy/Caddy.Dockerfile -t ferrumcore-caddy:local deploy
docker run --rm --network none ferrumcore-caddy:local caddy list-modules --versions
Get-Content -Raw -Encoding utf8 deploy/test-caddy.sh | docker run -i --rm --network none --entrypoint sh ferrumcore-caddy:local -c 'tr -d "\r" | sh -e'
```

測試容器使用臨時本機 CA、兩個回環來源與模擬後端，無須發布連接埠。一般 API 與 OPTIONS 預檢共用每個直接來源 IP 每滑動一秒 32 筆的額度，超額由邊緣回傳 429、`Retry-After: 1` 及 Problem JSON。跨來源用戶端可能只看到瀏覽器的 CORS 錯誤。後端另依 `config/caddy.toml.example` 限制每個來源身分每秒補充 16 筆、突發 32 筆。IPv4-mapped 位址先正規化為 IPv4，原生 IPv6 聚合至 `/64`；建立公平性再以 IPv4 `/24` 或 IPv6 `/48` 分組。Caddy 的直接來源鍵只作為獨立邊緣突發限制，仍轉送實體來源；後端會在建立任何持久來源桶前再次正規化，並為全域及每個來源群組保留可取消的建立額度。後續 admission 拒絕、無效查詢與失敗的預檢會釋放保留額度；通過這些先決條件的請求會在路由處理前提交來源用量，路由失敗或取消不會退還，因此完整 `/128` 邊緣鍵仍無法放大後端來源表或耗盡其他群組的建立額度。容量壓力會優先替換持有多個身分的群組；所有群組都只剩單一身分時改為替換最早可回收且沒有進行中請求的來源，因此閒置單例不保證持續保留。邊緣與後端分開計數。

Caddy 自行產生的 5xx 回應保留原狀態，使用 `http.upstream_failed`、Problem JSON 與安全標頭。後端回傳的 Problem JSON 維持原樣。資料庫短暫斷線期間拒絕受保護操作，服務恢復並通過就緒探針後才重新接收代理流量。

使用 Docker Compose 且後端服務名為 `server` 時，可在原有 Compose 檔案後疊加 `-f deploy/compose.restart.yaml`，由容器引擎在異常退出時退避重啟，最多 5 次。超過上限須由維運人員確認依賴及交易結果。執行 `sh deploy/test-restart.sh` 可用本機 `ferrumcore-caddy:local` 映像的隔離測試程序驗證重啟政策。

每個 Caddy 實例獨立計數，外掛每 5 秒清理閒置項目，活躍 IP 數量會影響記憶體需求。共用 NAT 或前置 CDN 的用戶會共用額度。此設定假定 Caddy 直接面對用戶，忽略用戶提供的轉送來源。跨容器部署時，請將 `FERRUM_UPSTREAM` 設為私有網路內可達的服務位址，後端只信任實際反代對端，避免公開後端連接埠。

### 監控與生命週期

| 項目 | 操作 |
| --- | --- |
| 指標 | 編入 `metrics` 並設 `FERRUM_METRICS=http`，由 Prometheus 拉取獨立的內網 `/metrics`。設為 `stdout` 時，正常停機會輸出指標快照。 |
| 日誌 | 收集結構化日誌，使用錯誤碼與 `trace_id` 關聯請求。保持敏感欄位的遮罩設定。 |
| 熱重載 | 修改受支援的 TOML 欄位時，服務先驗證新設定，再切換並排空舊快照。無效設定會被拒絕，現有快照繼續服務。變更環境變數或監聽位址時，請安排重啟。 |
| 優雅停機 | 傳送 `SIGTERM`（Unix）或在本機按 Ctrl+C。服務停止接收新流量並依設定期限排空。 |
| 連線容量 | 調整連線池大小時，以副本數乘上每副本的連線上限估算服務總額，另外保留 PostgreSQL 管理與遷移所需的連線。 |

## 第二階段選配功能

伺服器與 standard 可單獨或合併編入下列 Feature。編入後仍須在設定檔明確開啟，所有開關預設關閉。minimal 維持無外部服務。編譯範例為 `cargo build --locked -p ferrumcore-server --features redis,jwt,http2`。

| Feature | 執行期設定 | 必要條件與操作 |
|---|---|---|
| redis | modules.redis.enabled | [TLS 與 ACL](crates/redis/README.md)，另選 source_limit 或 login_limit。後者要求 auth。保留本機限制與 PostgreSQL Session。 |
| jwt | modules.jwt.enabled、generation | [本機公鑰及即時撤銷](crates/jwt/README.md)，兩個身分查詢端點使用 JWT 時均要求 identity.read。共存端點另開 modules.identity、auth 與 Cookie。 |
| http2 | modules.http2.enabled | [受控內網及容量](crates/http/README.md)，明確指定可信代理，啟用與停用需重啟。 |

切換至 `h2c` 時，先在新埠準備服務並驗證健康，再調整 [Caddy 上游設定](#建置與反向代理)，保留舊埠至排空。明文埠僅限受控內網。Caddy 對外 TLS 與 HTTP/2、HTTP/3 設定不隨之變動。若環境改寫 SETTINGS，請維持 HTTP/1.1，直到能確認代理至上游的交握與預算。

整合測試需 Docker、Node.js 及 OpenSSL。Redis 測試使用固定摘要映像，檢查 TLS、ACL、故障復原與 Release 延遲。執行 `cargo xtask redis`、`cargo xtask jwt`、`cargo xtask http2` 檢查真實服務、認證與本機傳輸。另以 `cargo fetch --locked` 備齊原始碼後執行 `cargo xtask http2-linux`，需要 Linux 容器、tar、Node.js 與 Docker。測試在隔離網路內以鎖定版本離線建置，驗證協定、真實 Caddy TLS、跨連線容量及停機。建置測試映像需可取得固定版本的工具與 Caddy 外掛。

以 `cargo xtask stack` 驗證兩個服務副本同時開啟 PostgreSQL、Redis、JWT 及內網 HTTP/2，經 Caddy 進行跨模組回歸。操作前請詳閱各模組的停用與復原前置條件。

## 授權

依 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 授權。完整工程規範見 [AGENTS.md](AGENTS.md)。
