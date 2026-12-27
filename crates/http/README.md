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

HTTP/1.1 使用從接收請求起算的絕對期限。等待分散式限流及取得處理名額合計最多 100 毫秒，父期限較早時依父期限。認證返回、本文解析完成、處理器每次恢復輪詢前及送回結果時，均不得讓已到期的操作繼續取得成功回應。純讀取逾期回覆 504。已登記寫入且無法確認結果時回覆 503 與原操作的結果未明錯誤碼，不附 Retry-After，須先查證。同步處理器執行途中無法被強制中斷。寫入操作須在可能送出前使用 `RequestContext::mark_mutation` 並向下傳遞 `lifetime().deadline()`。

## 來源 IP 限流

升級後預設每個來源每秒補充 16 個權杖，最多累積 32 個。來源超額不會扣除每實例共用的 128/s、突發 256 額度。通過 Host 與 Origin 驗證後先扣來源額度，再解析查詢或處理預檢。CORS 預檢另扣共用預檢桶，預設每秒 64、突發 128。共用桶拒絕時不退還來源權杖。僅精確的 `/health/startup`、`/health/live`、`/health/ready` 路徑豁免。

各連線共用解析後的來源 IP。僅信任核准代理，轉送資料無效時使用對端。IPv4 映射位址與對應 IPv4 共用，原生 IPv6 按完整位址區分。共用 NAT 的使用者會共用額度，多副本則分別計數。部署前請按實際流量調整。

限流回傳 429 與 `Retry-After: 1`，每個桶每秒至少補充一個權杖。來源表按雜湊分片，單片滿載可在總量達上限前對新來源回傳 503。新增來源時每次最多回收同片四個閒置且補滿的桶。透過 `Application::rate_limit_stats()` 讀取來源數、各類拒絕和代理回退次數。詳細設定見[設定套件](../config/README.md)。

## 設定、代理與認證標頭

僅信任實體對端命中白名單的轉送資訊。啟動和重載的設定檔讀取方式見[執行期套件](../runtime/README.md)。

`AuthHeaders` 最多保留 16 個單值標頭，每值上限 4,096 位元組。先處理唯一的 `Authorization`，剩餘欄位供 `x-*`，偵錯只顯示計數。

## Cookie Session 與 Refresh Cookie

使用 `CookieName::new("__Host-session")` 建立完整名稱，並以 `CookiePolicy` 宣告各端點的讀取、寫入及主要驗證憑證。將 `Endpoint::require_auth()` 或 `require_scope(...)` 與主要 Cookie 憑證搭配，即由 `Application::cookie_authenticator` 驗證。混合模式讓一般 API 沿用 Bearer，並為更新端點指定獨立的 Refresh Cookie。驗證器可覆寫 `authenticate_with_context` 取得請求截止時間與取消通知，既有閉包可沿用。`RequestContext::lifetime` 提供相同資訊。可用內建 auth 模組管理有效期、輪替與撤銷憑證。

`RequestContext::cookie` 只提供端點宣告可讀的值。`Reply::with_cookie` 簽發，`Reply::clear_cookie` 清除。`ApiError::clear_cookie` 須在非安全方法通過 HTTPS 及 CSRF 檢查，且端點可寫入該名稱。每個回應最多 4 筆變更，各用獨立的 `Set-Cookie` 欄位。受管理名稱在同一欄位或跨欄位重複時回傳 `400`。

Cookie 須經可信任 HTTPS 反代，固定使用 `__Host-`、`Secure`、`HttpOnly` 和 `Path=/`。`SameSite` 預設 `strict`。非安全方法須攜帶核准的 `Origin` 與 `X-CSRF-Protection: 1`。最終回應強制 `Cache-Control: no-store`。

在 [modules.redis] 下分別以 source_limit=true 啟用來源額度、login_limit=true 啟用登入額度，兩者預設關閉，均須 enabled=true。登入額度另需啟用 auth 並登錄固定 POST /api/auth/login。以可信代理解析後的 IP 計算。本機來源保護先執行，健康探針豁免，其他請求包含預檢適用來源額度。登入嘗試在本文及認證前計入，因此無效本文仍消耗額度。兩個桶獨立扣取，後續失敗不退款。本機登入保護、CSRF、Session、授權及資料庫撤銷檢查保留。超額回 429 及 Retry-After，容量不足、取消或 Redis 故障回 503，禁止轉用單機配額放行。調整任一開關須重啟。回退先於邊緣封鎖依賴配額的流量，再停用設定與 Feature。
