use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use ferrum_config::SameSite;
use ferrum_error::error_code;
use secrecy::{ExposeSecret, SecretString};

use crate::{ApiError, ClientInfo, Principal};

#[cfg(test)]
mod tests;

pub(crate) const CSRF_HEADER: &str = "x-csrf-protection";

/// 受管理 Cookie 的完整區分大小寫名稱。
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CookieName(String);

impl CookieName {
    /// 驗證名稱具有 `__Host-` 前綴，後綴只接受 ASCII 英數及 `_`、`-`、`.`。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ApiError> {
    /// let name = ferrum_http::CookieName::new("__Host-session")?;
    /// assert_eq!(name.as_str(), "__Host-session");
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(name: impl Into<String>) -> Result<Self, ApiError> {
        let name = name.into();
        let valid = name.strip_prefix("__Host-").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        });
        if !valid {
            return Err(invalid_cookie_output());
        }
        Ok(Self(name))
    }

    /// 取得送出的完整名稱。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for CookieName {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

/// 受保護的 Cookie 值，除錯輸出會遮蔽內容。
#[derive(Clone)]
pub struct CookieValue(SecretString);

impl CookieValue {
    /// 建立非空的 RFC 6265 Cookie 值。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ApiError> {
    /// let value = ferrum_http::CookieValue::new("opaque-test-value")?;
    /// assert!(!format!("{value:?}").contains("opaque-test-value"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(value: impl Into<String>) -> Result<Self, ApiError> {
        let value = value.into();
        if value.is_empty() || !valid_octets(&value) {
            return Err(invalid_cookie_output());
        }
        Ok(Self(value.into()))
    }

    /// 取得原始值，以便交由應用驗證憑證。呼叫端須避免記錄此值。
    pub fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }
}

impl PartialEq for CookieValue {
    fn eq(&self, other: &Self) -> bool {
        self.expose_secret() == other.expose_secret()
    }
}

impl Eq for CookieValue {}

impl fmt::Debug for CookieValue {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("CookieValue([redacted])")
    }
}

fn valid_octets(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, 0x21 | 0x23..=0x2B | 0x2D..=0x3A | 0x3C..=0x5B | 0x5D..=0x7E))
}

/// 端點允許使用的 Cookie 名稱與主要驗證憑證。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CookiePolicy {
    credential: Option<CookieName>,
    readable: BTreeSet<CookieName>,
    writable: BTreeSet<CookieName>,
}

impl CookiePolicy {
    /// 指定受保護端點唯一可接受的 Cookie 憑證。處理器讀取能力須另外宣告。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ApiError> {
    /// use ferrum_http::{CookieName, CookiePolicy};
    /// let name = CookieName::new("__Host-session")?;
    /// let policy = CookiePolicy::default().authenticate_with(name.clone());
    /// assert_eq!(policy.credential(), Some(&name));
    /// # Ok(())
    /// # }
    /// ```
    pub fn authenticate_with(mut self, name: CookieName) -> Self {
        self.credential = Some(name);
        self
    }

    /// 授權處理器透過請求上下文讀取指定名稱。
    pub fn read(mut self, name: CookieName) -> Self {
        self.readable.insert(name);
        self
    }

    /// 授權非安全方法的端點簽發或清除指定名稱。
    pub fn write(mut self, name: CookieName) -> Self {
        self.writable.insert(name);
        self
    }

    /// 取得唯一的主要 Cookie 憑證名稱。
    pub fn credential(&self) -> Option<&CookieName> {
        self.credential.as_ref()
    }

    /// 此端點是否可對至少一個名稱簽發或清除 Cookie。
    pub fn can_write(&self) -> bool {
        !self.writable.is_empty()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.credential.is_none() && self.readable.is_empty() && !self.can_write()
    }

    fn manages(&self, name: &str) -> bool {
        self.credential().is_some_and(|key| key.as_str() == name)
            || self.readable.contains(name)
            || self.writable.contains(name)
    }

    pub(crate) fn parse(&self, headers: &HeaderMap) -> Result<RequestCookies, ApiError> {
        let mut bytes = 0;
        let mut pairs = 0;
        let mut result = BTreeMap::new();
        for (index, field) in headers.get_all(header::COOKIE).iter().enumerate() {
            bytes += field.as_bytes().len();
            if index >= 4 || bytes > 8 * 1024 {
                return Err(ApiError::bad_request());
            }
            let field = field.to_str().map_err(|_| ApiError::bad_request())?;
            for pair in field.split(';') {
                pairs += 1;
                if pairs > 64 {
                    return Err(ApiError::bad_request());
                }
                let (name, value) = parse_pair(pair)?;
                if self.manages(name)
                    && result
                        .insert(name.to_owned(), CookieValue(SecretString::from(value)))
                        .is_some()
                {
                    return Err(ApiError::bad_request());
                }
            }
        }
        Ok(result)
    }

    pub(crate) fn for_handler(&self, mut cookies: RequestCookies) -> RequestCookies {
        cookies.retain(|name, _| self.readable.contains(name.as_str()));
        cookies
    }
}

pub(crate) type RequestCookies = BTreeMap<String, CookieValue>;

fn parse_pair(pair: &str) -> Result<(&str, &str), ApiError> {
    let pair = pair.trim_start_matches([' ', '\t']);
    let (name, raw) = pair.split_once('=').ok_or_else(ApiError::bad_request)?;
    let value = raw
        .strip_prefix('"')
        .and_then(|quoted| quoted.strip_suffix('"'))
        .unwrap_or(raw);
    if axum::http::HeaderName::from_bytes(name.as_bytes()).is_err() || !valid_octets(value) {
        return Err(ApiError::bad_request());
    }
    Ok((name, value))
}

/// 以應用的 Session 資料驗證受管理 Cookie。
pub trait CookieAuthenticator: Send + Sync + 'static {
    /// 依請求期限與取消通知驗證。既有實作預設沿用原入口，外層仍限制執行時間。
    fn authenticate_with_context<'a>(
        &'a self,
        value: &'a CookieValue,
        client: ClientInfo,
        _context: AuthenticationContext,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        self.authenticate(value, client)
    }

    /// 驗證選定憑證及可信連線資訊，回傳應用主體或安全的公開錯誤。
    fn authenticate<'a>(
        &'a self,
        value: &'a CookieValue,
        client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>>;
}

impl<F, Fut> CookieAuthenticator for F
where
    F: Fn(CookieValue, ClientInfo) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Principal, ApiError>> + Send + 'static,
{
    fn authenticate<'a>(
        &'a self,
        value: &'a CookieValue,
        client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(self(value.clone(), client))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct CookieChanges(BTreeMap<CookieName, CookieAction>);

#[derive(Clone, Debug, Eq, PartialEq)]
enum CookieAction {
    Issue(CookieValue, u64),
    Clear,
}

impl CookieChanges {
    pub(crate) fn issue(
        &mut self,
        name: CookieName,
        value: CookieValue,
        age: Duration,
    ) -> Result<(), ApiError> {
        if age.subsec_nanos() != 0 || !(1..=30 * 24 * 60 * 60).contains(&age.as_secs()) {
            return Err(invalid_cookie_output());
        }
        self.add(name, CookieAction::Issue(value, age.as_secs()))
    }

    pub(crate) fn clear(&mut self, name: CookieName) -> Result<(), ApiError> {
        self.add(name, CookieAction::Clear)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn add(&mut self, name: CookieName, action: CookieAction) -> Result<(), ApiError> {
        if self.0.len() >= 4 || self.0.contains_key(&name) {
            return Err(invalid_cookie_output());
        }
        self.0.insert(name, action);
        Ok(())
    }

    pub(crate) fn serialize(
        &self,
        policy: &CookiePolicy,
        same_site: SameSite,
    ) -> Result<CookieHeaders, ApiError> {
        self.0
            .iter()
            .map(|(name, action)| {
                if !policy.writable.contains(name) {
                    return Err(invalid_cookie_output());
                }
                cookie_header(name, action, same_site)
            })
            .collect::<Result<_, _>>()
            .map(CookieHeaders)
    }
}

fn cookie_header(
    name: &CookieName,
    action: &CookieAction,
    same_site: SameSite,
) -> Result<HeaderValue, ApiError> {
    let same_site = match same_site {
        SameSite::Strict => "Strict",
        SameSite::Lax => "Lax",
        SameSite::None => "None",
    };
    let value = match action {
        CookieAction::Issue(value, age) if valid_octets(value.expose_secret()) => {
            format!("{}={}; Max-Age={age}", name.as_str(), value.expose_secret())
        }
        CookieAction::Issue(..) => return Err(invalid_cookie_output()),
        CookieAction::Clear => format!(
            "{}=; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            name.as_str()
        ),
    };
    let mut header = HeaderValue::from_str(&format!(
        "{value}; Path=/; Secure; HttpOnly; SameSite={same_site}"
    ))
    .map_err(|_| invalid_cookie_output())?;
    header.set_sensitive(true);
    Ok(header)
}

#[derive(Clone)]
pub(crate) struct CookieHeaders(pub(crate) Vec<HeaderValue>);

pub(crate) fn invalid_cookie_output() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        error_code!("http.internal"),
    )
}

/// 驗證與後續操作共用的請求生命週期。離開路由或取消請求時通知持有者。
#[derive(Clone, Debug)]
pub struct AuthenticationContext {
    pub(crate) mutation: crate::context::Mutation,
    pub(crate) deadline: std::time::Instant,
    pub(crate) stop: tokio::sync::watch::Receiver<()>,
}

impl AuthenticationContext {
    /// 在驗證交易首次可能寫入前登記錯誤碼。未確認前逾時或取消須先查證。
    /// 同一次驗證的寫入須依序完成，不得覆蓋未確認的異動。
    ///
    /// ```
    /// # fn example(ctx: &ferrum_http::AuthenticationContext) {
    /// ctx.mark_mutation(ferrum_error::error_code!("auth.result_unknown"));
    /// # }
    /// ```
    pub fn mark_mutation(&self, code: ferrum_error::ErrorCode) {
        self.mutation
            .authentication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(code);
    }

    /// 僅在驗證交易已確認完成時解除標記，不影響端點登記的異動。
    ///
    /// ```
    /// # fn example(ctx: &ferrum_http::AuthenticationContext) {
    /// ctx.confirm_mutation();
    /// # }
    /// ```
    pub fn confirm_mutation(&self) {
        self.mutation
            .authentication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    /// 父請求的絕對截止時間，子操作不得延長。
    pub fn deadline(&self) -> std::time::Instant {
        self.deadline
    }

    /// 等待請求結束或被取消，已結束時立即返回。
    pub async fn cancelled(&self) {
        let _ = self.stop.clone().changed().await;
    }
}
