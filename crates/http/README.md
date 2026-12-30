# ferrumcore-http

選配 redis 後由 Application::with_redis 登錄，啟動時依 modules.redis.enabled 載入。靜態登錄與執行期設定缺一不可。必要探針與原有 readiness 共用，已知失敗拒絕操作。變更須重啟。

以不可變的設定與路由快照提供本機 HTTP 服務。

使用 `ServerPlan::prepare` 一次讀取設定，再以回傳的最早期限組裝相依。一般服務以 `ServerPlan::run` 接收系統訊號。已有停機通知的宿主可選 `ServerPlan::run_until`，兩者只可擇一執行，通知失敗會回報錯誤。所有結束路徑均須以同一個 `shutdown_deadline` 反序釋放相依。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-http --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_http::Application;
    let app = Application::default();
    assert_eq!(app.module_count(), 0);
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

## 請求期限與取消

HTTP/1.1 與原生 HTTP/2 共用從接收請求起算的絕對期限。等待分散式限流及取得處理名額合計最多 100 毫秒，父期限較早時依父期限。認證返回、本文解析完成、處理器每次恢復輪詢前及送回結果時，均不得讓已到期的操作繼續取得成功回應。純讀取逾期回覆 504。已登記寫入且無法確認結果時回覆 503 與原操作的結果未明錯誤碼，不附 Retry-After，須先查證。同步處理器執行途中無法被強制中斷。寫入操作須在可能送出前使用 `RequestContext::mark_mutation` 並向下傳遞 `lifetime().deadline()`。

## 來源 IP 限流

升級後預設每個來源每秒補充 16 個權杖，最多累積 32 個。來源超額不會扣除每實例共用的 128/s、突發 256 額度。通過 Host 與 Origin 驗證後先保留來源額度，再解析查詢或處理預檢。CORS 預檢另保留共用預檢桶，預設每秒 64、突發 128。成功預檢會提交來源權杖；一般請求通過分散式與共用 admission、查詢及就緒檢查後，在進入路由處理前提交。提交前的拒絕會釋放保留且不延長來源活動期限；路由的 4xx、5xx、逾時或取消仍保留已提交的來源用量。僅精確的 `/health/startup`、`/health/live`、`/health/ready` 路徑豁免。

各連線共用解析後的來源 IP。僅信任核准代理，轉送資料無效時使用對端。IPv4 映射位址與對應 IPv4 共用，原生 IPv6 按 `/64` 聚合。共用 NAT 或 IPv6 前綴的使用者會共用額度，多副本則分別計數。部署前請按實際流量調整。

限流回傳 429 與 `Retry-After: 1`，每個桶每秒至少補充一個權杖。IPv4 與 IPv4-mapped IPv6 共用標準 IPv4 身分，原生 IPv6 以 `/64` 作為來源身分；建立公平性另以 IPv4 `/24` 或 IPv6 `/48` 作為來源群組。新身分須同時保留全域及群組建立額度才進入暫存區；全域建立速率由 `per_ip_capacity / per_ip_idle_secs` 限制且初始突發最多 64 個，單一群組最多保留分片四分之一的來源及 16 個初始建立額度。一般請求通過共用與分散式 admission、有效查詢及就緒檢查後，在進入路由前提交來源活動；更早的拒絕會釋放來源權杖與建立額度，路由處理的失敗或取消不會退還已提交用量。來源表按群組雜湊分片，容量壓力時僅考慮額度已補滿的來源，優先從持有最多來源的群組選擇最早可回收且沒有進行中請求的身分；所有群組各僅剩一個來源時改為替換最早可回收的單例，避免新群組持續收到 503。額度尚未補滿或有待提交保留的來源不會被替換，但分片滿載時無法保證閒置或低頻單例繼續保留，雜湊分片與各實例獨立的建立額度也不提供跨實例的全域先後公平。登入限制器仍採獨立固定容量並於滿載時拒絕。透過 `Application::rate_limit_stats()` 讀取來源數、各類拒絕、建立或替換壓力及代理回退次數。詳細設定見[設定套件](../config/README.md)。

## 設定、代理與認證標頭

啟用內建 JWT 或原生 HTTP/2 時，`http.trusted_proxies` 必須有明確限制。設定檢查、啟動和重載均拒絕空清單、涵蓋整個 IPv4、IPv6 或 IPv4 映射空間的單一或合併網段。僅信任實體對端命中白名單的轉送資訊。HTTP/2 另限制實際對端為內網來源，代理清單異動須重啟。啟動和重載的設定檔讀取方式見[執行期套件](../runtime/README.md)。

`AuthHeaders` 最多保留 16 個單值標頭，每值上限 4,096 位元組。先處理唯一的 `Authorization`，剩餘欄位供 `x-*`，偵錯只顯示計數。內建 JWT 驗證器遇到重複、混合或無效憑證時拒絕。

## Cookie Session 與 Refresh Cookie

使用 `CookieName::new("__Host-session")` 建立完整名稱，並以 `CookiePolicy` 宣告各端點的讀取、寫入及主要驗證憑證。將 `EndpointDraft::require_auth()` 或 `require_scope(...)` 與主要 Cookie 憑證搭配，即由 `Application::cookie_authenticator` 驗證。混合模式讓一般 API 沿用 Bearer，並為更新端點指定獨立的 Refresh Cookie。驗證器可覆寫 `authenticate_with_context` 取得請求截止時間與取消通知，既有閉包可沿用。`RequestContext::lifetime` 提供相同資訊。可用內建 auth 模組管理有效期、輪替與撤銷憑證。

`RequestContext::cookie` 只提供端點宣告可讀的值。`Reply::with_cookie` 簽發，`Reply::clear_cookie` 清除。`ApiError::clear_cookie` 須在非安全方法通過 HTTPS 及 CSRF 檢查，且端點可寫入該名稱。每個回應最多 4 筆變更，各用獨立的 `Set-Cookie` 欄位。受管理名稱在同一欄位或跨欄位重複時回傳 `400`。

Cookie 須經可信任 HTTPS 反代，固定使用 `__Host-`、`Secure`、`HttpOnly` 和 `Path=/`。`SameSite` 預設 `strict`。非安全方法須攜帶核准的 `Origin` 與 `X-CSRF-Protection: 1`。最終回應強制 `Cache-Control: no-store`。

在 [modules.redis] 下分別以 source_limit=true 啟用來源額度、login_limit=true 啟用登入額度，兩者預設關閉，均須 enabled=true。登入額度另需啟用 auth 並登錄固定 POST /api/auth/login。以可信代理解析後的 IP 計算。本機來源保護先執行，健康探針豁免，其他請求包含預檢適用來源額度。登入嘗試在本文及認證前計入，因此無效本文仍消耗額度。兩個桶獨立扣取，後續失敗不退款。本機登入保護、CSRF、Session、授權及資料庫撤銷檢查保留。超額回 429 及 Retry-After，容量不足、取消或 Redis 故障回 503，禁止轉用單機配額放行。調整任一開關須重啟。回退先於邊緣封鎖依賴配額的流量，再停用設定與 Feature。

## JWT 身分查詢

編入 jwt，並在 [modules.jwt] 設 enabled=true 與正整數 generation。FERRUM_JWT_DIRECTORY 指向受控絕對目錄，放置 keys-1.json 等對應世代的不可變公鑰政策與 active.json。停用時不要求檔案或背景工作。只在可信代理確認 HTTPS 後使用。GET /api/v1/jwt/me 明確要求 Bearer 和 identity.read。另啟用 auth、Cookie 及 [modules.identity] 的 enabled=true 才開放 GET /api/v1/identity/me 以 Session 或 JWT 擇一。兩個端點以 JWT 存取時均須具備 `identity.read`。混合端點以 `with_jwt_scope` 附加 JWT 範圍，Session 沿用既有需求。額外範圍與端點共用範圍同時生效，OpenAPI 的 `x-jwt-required-scopes` 列出 JWT 所需的範圍。帶有 Authorization 和 Cookie 時拒絕，驗證失敗不切換。JWT 主體固定有 jwt. 前綴。Session 路徑維持原本 PostgreSQL 撤銷檢查。

啟用 JWT 驗證器時，`SessionRoute` 以方法、操作識別碼和路徑三者辨識登入、身分查詢、輪替、登出與全部登出，這五個端點一律拒絕 `Authorization`。單純以 `auth.` 開頭的自訂標頭認證操作仍使用其登錄的 `Authenticator`，但此命名空間同送 Cookie 和 Authorization 仍遭拒絕。僅支援 Cookie 憑證的操作不接受替代標頭。

active.json 是單行 JSON 物件，包含 issuer、audience 及 entries 陣列，各項必須包含 sub、jti、expires（Unix 秒）和 scopes（字串陣列）。簽發者與受眾必須為 1 至 256 個可見 ASCII 字元。每個 sub 為 1 至 120 個字元，jti 為 16 至 128 個字元，僅准英數與 `._-`。拒絕重複 jti、超過 64 項或重複的範圍、未知或重複欄位，以及把公鑰、宣告或授權物件改為位置陣列。任何無效項目都會使整份允許清單失效。撤銷時以同一目錄的原子替換移除對應項目，所有實例必須使用具一致讀取保證的同一權威來源。禁止非同步鏡像與本機權限快取。每次請求雙讀並比對，檔案最多 64 KiB、256 項。每服務最多 16 個阻塞工作，期限採父期限與 500 毫秒的較早者，已執行的阻塞工作即使逾時也持有許可至完成。缺少授權回 401、權限不足回 403、讀取異常或容量不足回 503。讀取後才撤銷不追溯已完成的授權決策。

輪替先發布新世代檔，再原子更新設定 generation。只有整體路由準備成功才切換。失敗保留前一世代，執行中拒絕倒退。同世代不重讀金鑰，重啟時部署方須保障設定不可回滾。緊急撤銷先移除允許項目並封鎖端點。停用先封鎖兩個新增路徑，停用 identity 與 jwt 後重啟，再移除 Feature。不得將複製舊檔案作為撤銷復原方式。

## 內網原生 HTTP/2

公開連線仍交由 Caddy 終止 TLS。預設後端維持 HTTP/1.1。只有編入 http2 且設定 [modules.http2] enabled=true 才切換單一監聽埠為 h2c prior knowledge。不可使用公開明文、協定嗅探或失敗降級。實體來源須為回送、私有 IPv4 或 IPv6 ULA，且命中 http.trusted_proxies，部署端仍須以防火牆封鎖其他服務。建議只綁回送或隔離網橋。啟用、停用或調整此模式的可信代理必須重啟。

上限為 32 條連線，每連線 8 個串流，另受共用的 max_in_flight 與入場上限保護。每串流初始視窗 16 KiB，連線 65,535 位元組。HPACK 動態表 4 KiB，解碼標頭清單 16 KiB，普通標頭 64 個。壓縮標頭區塊最多 4 個框架及 16 KiB，每框架最大 16 KiB。每連線每秒分段計數 2,048 框架，非資料及非標頭類別至多 128 個。未完成前言、框架或標頭限時 5 秒。每個串流最多交給 Hyper 一段 16 KiB 的本文，直到傳輸層釋放該段的最後一份參照才交出下一段。對端擴大可收框架也不會改變此上限。開始送出回應後限時 5 秒，逾期釋放串流。若連線寫入、刷新或關閉持續阻塞 5 秒則終止連線。已交給作業系統的資料不代表對端收到，連線中斷不得自行重送。應用請求及回應各限 16 與 64 KiB。按滿載 256 個串流估計，僅請求與回應內容上界合計 20 MiB，另有流量控制、解碼、框架、執行緒及系統緩衝，不是 RSS 硬上限。閒置偵測 15 秒，PING 逾時 5 秒，連線 300 秒發 GOAWAY，再給最多 10 秒。停機仍以服務總期限為準。

以 :authority 核對白名單，若有 Host 必須相符。:scheme 不作為可信 HTTPS 的依據。失敗沿用 HTTP 入口問題詳情。連線級超限可直接終止，無法保證有 HTTP 回應。入場完成後的應用觀測值無法證明本文完整送達，請另核對 `http.stream_failed`、`http.stream_refused` 與 `http.transport_failed`。回退先排空流量，同步還原 Caddy 上游及服務設定至 HTTP/1.1，最後移除 Feature。

在部署設定中將 FERRUM_UPSTREAM_PROTOCOL 設為 h2c，對應上游必須專用於此協定。預設 1.1。Caddy 對外 TLS 與 HTTP/2、HTTP/3 設定不隨之變動。切換時先在新埠準備服務並驗證健康，再切換代理，保留舊埠至排空。不要把明文埠公開。若環境改寫 SETTINGS，請維持 HTTP/1.1，直到能確認代理至上游的交握與預算。
