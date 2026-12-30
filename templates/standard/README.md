# FerrumCore Standard

選用 `--features redis` 且明確設定 `[modules.redis]` 的 `enabled = true` 才會連線。需以 FERRUM_REDIS_HOST、FERRUM_REDIS_PORT、FERRUM_REDIS_USER、FERRUM_REDIS_PASSWORD_FILE、FERRUM_REDIS_CA_FILE 指定主機、連接埠、受限 ACL 角色與受控檔案。啟用或停用須重啟，失去依賴將停止就緒。不得用 Redis 取代 PostgreSQL 工作階段。

啟用分散式配額前，必須在專用的 Redis 8 單主設定 noeviction、停用資料及 ACL 持久化，使用 deploy/redis-quota.cjs 預置該程序專屬的角色、唯讀世代權威及雙份配額。應用另需 FERRUM_REDIS_RUN_ID 與 FERRUM_REDIS_EPOCH。兩者是識別資料，須另配獨立服務密碼。禁止賦予應用 INFO、CONFIG 或 ACL 管理權限。復原須先封鎖受保護的流量並隔離舊主，確認最後可能寫入後至少 65 秒再換代。舊標記不存在時，須依可信部署紀錄給定 FC_OLD_EPOCH。狀態不明維持封鎖。完整步驟見匯出專案的 framework/crates/redis/README.md。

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

## 授權

模板可選用 MIT 或 Apache-2.0（見根目錄 `LICENSE-MIT` 與 `LICENSE-APACHE`）。

## Cookie Session 與混合模式

Cookie 預設停用。以 `Endpoint::with_cookie_policy` 宣告各端點可讀、可寫及主要驗證的 `CookieName`，並透過 `Application::cookie_authenticator` 註冊驗證器。純 Cookie Session 以 Cookie 驗證日常 API。混合模式保留短期 Bearer，並在登入、更新和登出端點處理 Refresh Cookie。可使用內建 auth 模組處理登入、期限、輪替與撤銷。

設定 `http.cookies_enabled = true`，讓 `http.allowed_hosts` 包含外部主機名稱，並將實際反代對端列入 `http.trusted_proxies`。由同一 HTTPS 來源提供前端與 `/api/*`。本機也使用 HTTPS 反代及受信任的開發 CA，例如讓本機 Caddy 提供 `https://localhost` 並轉送完整 Host。跨來源須設定明確的 HTTPS `http.allowed_origins` 與 `http.allow_credentials = true`，且前端須使用 `credentials: "include"`。跨站另需設定 `http.cookie_same_site = "none"`，實際傳送仍受瀏覽器的第三方 Cookie 政策約束。

Cookie 路由的非安全方法，包括首次登入，須攜帶核准的 `Origin` 與 `X-CSRF-Protection: 1`。透過 `Reply::with_cookie` 或 `Reply::clear_cookie` 回傳變更。反代須原樣轉送每筆 `Set-Cookie` 與 `Cache-Control: no-store`。可使用 `--check` 驗證設定。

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

在 [modules.redis] 下分別以 source_limit=true 啟用來源額度、login_limit=true 啟用登入額度，兩者預設關閉，均須 enabled=true。登入額度另需啟用 auth 並登錄固定 POST /api/auth/login。以可信代理解析後的 IP 計算。本機來源保護先執行，健康探針豁免，其他請求包含預檢適用來源額度。登入嘗試在本文及認證前計入，因此無效本文仍消耗額度。兩個桶獨立扣取，後續失敗不退款。本機登入保護、CSRF、Session、授權及資料庫撤銷檢查保留。超額回 429 及 Retry-After，容量不足、取消或 Redis 故障回 503，禁止轉用單機配額放行。調整任一開關須重啟。回退先於邊緣封鎖依賴配額的流量，再停用設定與 Feature。

啟用內建 JWT 或原生 HTTP/2 時，`http.trusted_proxies` 必須有明確限制。設定檢查、啟動和重載均拒絕空清單、涵蓋整個 IPv4、IPv6 或 IPv4 映射空間的單一或合併網段。僅信任實體對端命中白名單的轉送資訊。HTTP/2 另限制實際對端為內網來源，代理清單異動須重啟。啟動和重載的設定檔讀取方式詳見匯出後的 `framework/crates/runtime/README.md`（原工作區位於 `crates/runtime/README.md`）。

## JWT 身分查詢

編入 jwt，並在 [modules.jwt] 設 enabled=true 與正整數 generation。FERRUM_JWT_DIRECTORY 指向受控絕對目錄，放置 keys-1.json 等對應世代的不可變公鑰政策與 active.json。停用時不要求檔案或背景工作。只在可信代理確認 HTTPS 後使用。GET /api/v1/jwt/me 明確要求 Bearer 和 identity.read。另啟用 auth、Cookie 及 [modules.identity] 的 enabled=true 才開放 GET /api/v1/identity/me 以 Session 或 JWT 擇一。兩個端點以 JWT 存取時均須具備 `identity.read`。混合端點以 `with_jwt_scope` 附加 JWT 範圍，Session 沿用既有需求。額外範圍與端點共用範圍同時生效，OpenAPI 的 `x-jwt-required-scopes` 列出 JWT 所需的範圍。帶有 Authorization 和 Cookie 時拒絕，驗證失敗不切換。JWT 主體固定有 jwt. 前綴。Session 路徑維持原本 PostgreSQL 撤銷檢查。

active.json 是單行 JSON 物件，包含 issuer、audience 及 entries 陣列，各項必須包含 sub、jti、expires（Unix 秒）和 scopes（字串陣列）。簽發者與受眾必須為 1 至 256 個可見 ASCII 字元。每個 sub 為 1 至 120 個字元，jti 為 16 至 128 個字元，僅准英數與 `._-`。拒絕重複 jti、超過 64 項或重複的範圍、未知或重複欄位，以及把公鑰、宣告或授權物件改為位置陣列。任何無效項目都會使整份允許清單失效。撤銷時以同一目錄的原子替換移除對應項目，所有實例必須使用具一致讀取保證的同一權威來源。禁止非同步鏡像與本機權限快取。每次請求雙讀並比對，檔案最多 64 KiB、256 項。每服務最多 16 個阻塞工作，期限採父期限與 500 毫秒的較早者，已執行的阻塞工作即使逾時也持有許可至完成。缺少授權回 401、權限不足回 403、讀取異常或容量不足回 503。讀取後才撤銷不追溯已完成的授權決策。

輪替先發布新世代檔，再原子更新設定 generation。只有整體路由準備成功才切換。失敗保留前一世代，執行中拒絕倒退。同世代不重讀金鑰，重啟時部署方須保障設定不可回滾。緊急撤銷先移除允許項目並封鎖端點。停用先封鎖兩個新增路徑，停用 identity 與 jwt 後重啟，再移除 Feature。不得將複製舊檔案作為撤銷復原方式。

## 內網原生 HTTP/2

公開連線仍交由 Caddy 終止 TLS。預設後端維持 HTTP/1.1。只有編入 http2 且設定 [modules.http2] enabled=true 才切換單一監聽埠為 h2c prior knowledge。不可使用公開明文、協定嗅探或失敗降級。實體來源須為回送、私有 IPv4 或 IPv6 ULA，且命中 http.trusted_proxies，部署端仍須以防火牆封鎖其他服務。建議只綁回送或隔離網橋。啟用、停用或調整此模式的可信代理必須重啟。

上限為 32 條連線，每連線 8 個串流，另受共用的 max_in_flight 與入場上限保護。每串流初始視窗 16 KiB，連線 65,535 位元組。HPACK 動態表 4 KiB，解碼標頭清單 16 KiB，普通標頭 64 個。壓縮標頭區塊最多 4 個框架及 16 KiB，每框架最大 16 KiB。每連線每秒分段計數 2,048 框架，非資料及非標頭類別至多 128 個。未完成前言、框架或標頭限時 5 秒。每個串流最多交給 Hyper 一段 16 KiB 的本文，直到傳輸層釋放該段的最後一份參照才交出下一段。對端擴大可收框架也不會改變此上限。開始送出回應後限時 5 秒，逾期釋放串流。若連線寫入、刷新或關閉持續阻塞 5 秒則終止連線。已交給作業系統的資料不代表對端收到，連線中斷不得自行重送。應用請求及回應各限 16 與 64 KiB。按滿載 256 個串流估計，僅請求與回應內容上界合計 20 MiB，另有流量控制、解碼、框架、執行緒及系統緩衝，不是 RSS 硬上限。閒置偵測 15 秒，PING 逾時 5 秒，連線 300 秒發 GOAWAY，再給最多 10 秒。停機仍以服務總期限為準。

以 :authority 核對白名單，若有 Host 必須相符。:scheme 不作為可信 HTTPS 的依據。失敗沿用 HTTP 入口問題詳情。連線級超限可直接終止，無法保證有 HTTP 回應。回退先排空流量，同步還原 Caddy 上游及服務設定至 HTTP/1.1，最後移除 Feature。

在部署設定中將 FERRUM_UPSTREAM_PROTOCOL 設為 h2c，對應上游必須專用於此協定。預設 1.1。Caddy 對外 TLS 與 HTTP/2、HTTP/3 設定不隨之變動。切換時先在新埠準備服務並驗證健康，再切換代理，保留舊埠至排空。不要把明文埠公開。若環境改寫 SETTINGS，請維持 HTTP/1.1，直到能確認代理至上游的交握與預算。
