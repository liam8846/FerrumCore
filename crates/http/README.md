# ferrumcore-http

以不可變的設定與路由快照提供本機 HTTP 服務。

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

## Cookie Session 與 Refresh Cookie

使用 `CookieName::new("__Host-session")` 建立完整名稱，並以 `CookiePolicy` 宣告各端點的讀取、寫入及主要驗證憑證。將 `Endpoint::require_auth()` 或 `require_scope(...)` 與主要 Cookie 憑證搭配，即由 `Application::cookie_authenticator` 驗證。混合模式讓一般 API 沿用 Bearer，並為更新端點指定獨立的 Refresh Cookie。應用負責驗證有效期、輪替及撤銷憑證。

`RequestContext::cookie` 只提供端點宣告可讀的值。`Reply::with_cookie` 簽發，`Reply::clear_cookie` 清除。`ApiError::clear_cookie` 須在非安全方法通過 HTTPS 及 CSRF 檢查，且端點可寫入該名稱。每個回應最多 4 筆變更，各用獨立的 `Set-Cookie` 欄位。受管理名稱在同一欄位或跨欄位重複時回傳 `400`。

Cookie 須經可信任 HTTPS 反代，固定使用 `__Host-`、`Secure`、`HttpOnly` 和 `Path=/`。`SameSite` 預設 `strict`。非安全方法須攜帶核准的 `Origin` 與 `X-CSRF-Protection: 1`。最終回應強制 `Cache-Control: no-store`。
