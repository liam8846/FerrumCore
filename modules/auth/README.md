# ferrumcore-module-auth

本模組提供帳號、密碼、登入及工作階段的領域契約。預設不編入 Tokio、Argon2 或資料庫驅動。預設未註冊任何 HTTP 路由，沒有可用於正式服務的記憶體儲存。

## 使用方式

- `LoginName` 接受 1 至 64 個 ASCII 英數字、點、底線及連字號，首字限英數字。以小寫名稱作為唯一鍵。
- `Password` 接收 `secrecy::SecretString`，保留所有空白和 Unicode 原文。登入候選值限制 1 至 128 個字元。新密碼另須至少 15 個字元，且不得命中本機封鎖清單。呼叫端不得把密碼或紀錄寫入日誌。
- `AccountStore` 的建立、改密碼和停用操作限上層已授權的管理流程。密碼紀錄由 `PasswordService::hash` 產生。管理變更必須提升版本並撤銷全部工作階段。
- `login` 必須由已完成來源限流的應用呼叫。呼叫端負責產生全新憑證並只傳入 SHA-256 摘要。帳號查詢完成即釋放連線，密碼驗證後由儲存層在同一交易複核版本與停用狀態，再依驗證結果處理冷卻：冷卻中的錯誤密碼不遞增或延長期限，正確密碼原子清除冷卻並建立工作階段。未知、停用及密碼錯誤對外一律拒絕。15 分鐘內第 5 次失敗起冷卻 30 秒，後續倍增，最多 15 分鐘，成功後清零。
- `SessionStore` 提供查驗、輪替、單一及全部撤銷。每帳號最多 5 筆有效工作階段，超額淘汰最舊者。閒置滿 30 分鐘或建立滿 12 小時即失效。輪替保留建立時間、原子更換摘要並遞增世代。過期、撤銷或版本不符時不得復活。舊摘要在輪替後 5 分鐘內只可用於撤銷原工作階段。每個工作階段最多保留 64 個關聯，若下一個位置仍有效則拒絕輪替。舊摘要無法授權新請求。
- 所有儲存及密碼操作均傳入父層 `std::time::Instant` 截止時間。遇到 `ResultUnknown` 應先查證，禁止直接重送。在 PostgreSQL 上執行異動前應先建立 `OperationId`，保留至結果確認。

## 選配密碼服務

啟用 `password` Feature 時，使用 RustCrypto Argon2id v19、19,456 KiB、2 次迭代、平行度 1、16 位元組獨立隨機鹽和 32 位元組輸出。只接受上述 PHC 格式及成本。既有異質紀錄須另行規劃移轉。服務不會自行下載密碼清單。

由部署端提供受控且非空的常見及已洩漏密碼清單，預先將每筆完整 UTF-8 原文轉成 32 位元組 SHA-256 摘要，再交給 `Argon2id::new`。最多 1,000,000 筆。此清單只用於拒絕弱密碼，帳號密碼必須以 Argon2id 儲存。

每程序共用一個服務實例，可複製控制代碼。依記憶體和 CPU 預算指定 1 至 32 個工作許可。使用啟用計時器的 Tokio runtime。容量已滿立即回傳 `Busy`，不另排隊。已開始的阻塞工作在逾時或取消後仍占用許可直到結束，工作本身不寫入儲存。

容量評估須同時量測目標執行環境的程序高水位。`concurrency = 2` 的兩個 Argon2id 工作區合計 38 MiB，另外還有執行緒、配置器保留頁面、資料庫、請求、記錄與重載時的資源。Linux GNU 與靜態 musl 需分開估算。以同一部署映像、CPU 配額及預期併發執行持續錯誤登入、撤銷、重載與排空測試。保留程序及容器記憶體峰值、OOM 計數與執行時間。若超出容量，先隔離流量、調整資源配置或減少工作許可並重測。不得降低密碼驗證成本或放寬限流。

## PostgreSQL 儲存與遷移

`migration` 提供 18 筆循序修訂。`postgres` 包含遷移與 `PostgresStore`，借用經驗證的服務角色池。伺服器、遷移工具和 standard 範本以 `auth-storage` 選配認證遷移。遷移工具預設含 example，伺服器預設不含，兩端須明確選擇相同的已部署模組。僅有認證時兩端使用 `--no-default-features --features auth-storage`，包含 example 時使用 `--features example,auth-storage`。已套用的模組必須保留在計畫中。

`PostgresStore::tracked` 綁定單次異動識別碼，與業務操作同交易寫入 24 小時的查證紀錄。重複識別碼會回復整筆異動。以 `committed` 查證是否已提交，查無資料不代表已回復。登入失敗計數也可提交，查證結果不能做為授權依據。單一登出未改變工作階段時不寫入查證紀錄。HTTP 異動保留最多 500 毫秒查證，無法確認時回傳 503 與 `auth.result_unknown`，不變更 Cookie，也不自動重試。無法恢復新憑證時須重新登入。

以主庫時間判斷期限。工作階段與冷卻欄位使用 Unix 微秒。活動時間至多每 60 秒寫入一次，可能提早不足 60 秒閒置到期，輪替時立即寫入。權限以小寫 ASCII 名稱識別，管理端可用 `replace_permissions` 一次替換至多 64 項。既有帳號若超過 64 項，須先調整權限，讀取時會拒絕整組資料，不會截斷。變更時提高版本並撤銷所有工作階段。

`cleanup` 每次最多刪除各 128 筆失效工作階段與過期操作紀錄。`run_cleanup` 每秒最多執行一批，由模組組裝端持有並監督，發出停止訊號後應等待執行中的批次排空，再關閉池。尚未送出任何刪除語句即遇連線不可用或逾時時，下一批等待時間由 1 秒倍增至最多 30 秒，成功後恢復 1 秒。寫入後失敗會停止工作，不重送未明交易。清理延誤不影響效期判斷。

## 啟動與重載

模組的 `http` Feature 組合密碼服務、PostgreSQL 與 HTTP 配接器，`openapi` 另附契約。使用 `SessionHttp::attach` 或 `attach_openapi`，並掛載部署計畫的相容性檢查。啟用後伺服器監督清理工作，結束時通知並限時排空。只匯出契約時不連接資料庫。HTTP 主體最多接受 64 項權限，超限拒絕驗證。儲存替身僅供單元測試。本模組禁止發布。

### 容量與監控

啟用認證時，`http.max_response_bytes` 至少須為 4,333，才能容納 20 位數主體及 64 個各 64 位元組的權限與 JSON 結構。容量不足時拒絕啟動或整次重載。登入候選通過格式檢查後，未知與停用帳號會以服務世代專屬的 keyed mapping 分散至 16 筆不可登入的誘餌狀態；未知、停用、密碼錯誤及冷卻期間的拒絕都執行交易、列鎖、主庫時間讀取、失敗狀態保存及提交，再補足自開始處理起至少 50 毫秒。相同候選在同一服務世代會鎖定同一筆誘餌狀態，不同候選可分散鎖競爭，且外部無法由原始碼預先計算誘餌列。

每個程序的所有來源與帳號共用 `concurrency` 個 Argon2 工作許可，無空位時立即回覆 503；公開端點另按可信來源 IP 限流，選配 Redis 可將來源額度延伸至多副本。`FailureWindow` 只抑制冷卻中的重複資料庫寫入並保留風險狀態，不是密碼猜測限流器。分散來源仍可競爭全域但有界的驗證容量；在雜湊前按帳號拒絕會讓匿名攻擊者重新鎖定帳號，因此若要限制跨來源的單一帳號猜測率，必須先提供不受該限制控制的獨立 step-up 或復原憑證。

啟用 `metrics` 並選擇 `FERRUM_METRICS=http` 或 `stdout` 時，主程式與 standard 範本輸出 `ferrum_http_rate_limit_*`、`ferrum_http_proxy_fallback_total`、`ferrum_auth_login_*`、`ferrum_auth_verification_busy_total` 與 `ferrum_auth_cleanup_*`。指標不含個別來源或帳號標籤。自訂組裝可使用 `SessionHttp::attach_observed` 或 `attach_openapi_observed` 並保留單一服務專用的 `SessionStats`。

清理監控應同時檢查最近成功的 Unix 秒數、退避秒數與延後次數。取得連線前遭拒會退避，清理 SQL 缺少權限或結構不相容時停止，可能寫入後的未明結果不重送。停止服務後 HTTP 指標端點也會關閉，須一併監控程序健康與抓取失敗。

### 選配本機帳密與 Session

伺服器使用 `--features auth` 及 `FERRUM_POSTGRES=required`。請先用遷移工具的 `--no-default-features --features auth-storage -- --plan` 核對計畫。若已部署 example，兩端的 Feature 都須一併包含 `example`。使用分離的遷移角色完成遷移，再以服務角色執行 `--check`。沒有預設帳號或公開註冊端點。

在既有 `[http]` 啟用 `cookies_enabled`、設定可信反代與正確主機，保留 `cookie_same_site = "strict"`。在 `[modules.auth]` 設定 `enabled = true`、`concurrency = 2`，並以 `blocked_sha256` 字串陣列提供非空的本機弱密碼清單，每項為 64 字元小寫十六進位 SHA-256 摘要。整份 TOML 限 64 KiB。啟停與變更認證設定須重啟。未編入或依賴不完整時拒絕啟動。

所有端點都要求可信 HTTPS。POST 請用 `application/json` 並傳送符合政策的 `Origin` 及 `X-CSRF-Protection: 1`。登入由每個程序按來源 IP 再限流，每秒補一枚、突發五次，最多記錄 16,384 個來源。

| 操作 | 行為 |
| --- | --- |
| `POST /api/auth/login` | JSON 欄位 `username`、`password`。成功後寫入 `__Host-session`。 |
| `GET /api/auth/me` | 回傳 `subject` 與 `scopes`，不含登入名稱或憑證。 |
| `POST /api/auth/renew` | 傳送 `{}`。輪替並保留原絕對期限。並行失敗不清除 Cookie。 |
| `POST /api/auth/logout` | 傳送 `{}`。撤銷當前工作階段並清除 Cookie，已失效或缺少 Cookie 也可清除。 |
| `POST /api/auth/logout-all` | 傳送 `{}`。驗證後撤銷該帳號所有工作階段並清除 Cookie。 |

Cookie 使用 32 位元組安全亂數的小寫十六進位編碼，設定 `Path=/; Secure; HttpOnly` 且無 Domain。主庫只保存傳輸值的 SHA-256 摘要。工作階段閒置 30 分鐘或累計 12 小時失效。回應不包含憑證本文。冷卻期間的錯誤帳密仍回覆 401，正確帳密清除冷卻並建立工作階段；來源超額回覆 429，儲存或密碼工作容量不足回覆 503。

## 本機驗證

```text
cargo test --locked -p ferrumcore-module-auth --no-default-features
cargo test --locked -p ferrumcore-module-auth --all-features
cargo test --locked --release -p ferrumcore-module-auth --features password standard_phc_round_trip -- --nocapture
```
