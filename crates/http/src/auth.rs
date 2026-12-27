use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;

use axum::http::{HeaderMap, StatusCode};
use ferrum_error::error_code;
use ferrum_kernel::MAX_PRINCIPAL_SCOPES;
use secrecy::{ExposeSecret, SecretString};

use crate::{ApiError, ClientInfo};

mod namespace;
pub use namespace::SessionRoute;

#[cfg(test)]
mod tests;

const MAX_AUTH_HEADERS: usize = 16;
const MAX_AUTH_VALUE_LEN: usize = 4096;
const MAX_SUBJECT_LEN: usize = 128;
const MAX_SCOPE_LEN: usize = 64;

/// 端點所需的存取驗證層級。預設為公開，不接受隱含降級。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AuthRequirement {
    /// 明確公開操作，不需要身分憑證。
    #[default]
    Public,
    /// 必須通過 `Authenticator` 驗證，不限制權限範圍。
    Authenticated,
    /// 必須通過驗證且具備指定的權限範圍識別。
    Scope(&'static str),
}

/// 通過驗證後的呼叫端身分與權限範圍集合。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Principal {
    subject: String,
    scopes: BTreeSet<String>,
}

impl Principal {
    /// 建立已驗證主體。`subject` 須為 1 至 128 個無空白可印 ASCII 字元，
    /// 最多 64 個合規權限範圍（小寫英數與 `.`、`_`、`:`、`-`）。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ApiError> {
    /// use ferrum_http::Principal;
    /// let user = Principal::new("usr_42", ["orders.read".into()])?;
    /// assert!(user.has_scope("orders.read"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(
        subject: impl Into<String>,
        scopes: impl IntoIterator<Item = String>,
    ) -> Result<Self, ApiError> {
        let subject = subject.into();
        if !valid_subject(&subject) {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                error_code!("http.unauthorized"),
            ));
        }
        let mut collected = BTreeSet::new();
        for scope in scopes {
            if !valid_scope(&scope) || collected.len() >= MAX_PRINCIPAL_SCOPES {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    error_code!("http.unauthorized"),
                ));
            }
            collected.insert(scope);
        }
        Ok(Self {
            subject,
            scopes: collected,
        })
    }

    /// 取得通過驗證的主體識別字串。
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// 取得主體具備的權限範圍唯讀集合。
    pub fn scopes(&self) -> &BTreeSet<String> {
        &self.scopes
    }

    /// 檢查主體是否具備指定權限範圍。
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.contains(scope)
    }
}

/// 傳遞至驗證器的受控標頭視圖，只保留 `authorization` 與單值 `x-*` 標頭。
#[derive(Clone, Default)]
pub struct AuthHeaders {
    headers: BTreeMap<String, SecretString>,
}

impl std::fmt::Debug for AuthHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthHeaders")
            .field("count", &self.headers.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for AuthHeaders {
    fn eq(&self, other: &Self) -> bool {
        self.headers.len() == other.headers.len()
            && self.headers.iter().all(|(k, v)| {
                other
                    .headers
                    .get(k)
                    .is_some_and(|w| v.expose_secret() == w.expose_secret())
            })
    }
}

impl Eq for AuthHeaders {}

impl AuthHeaders {
    /// 取得單值 `Authorization` 標頭內容。
    pub fn authorization(&self) -> Option<&str> {
        self.headers
            .get("authorization")
            .map(ExposeSecret::expose_secret)
    }

    /// 依 `Bearer <token>` 格式解析單值認證權杖，拒絕空白或含控制字元內容。
    ///
    /// ```
    /// use ferrum_http::AuthHeaders;
    /// let empty = AuthHeaders::default();
    /// assert_eq!(empty.bearer_token(), None);
    /// ```
    pub fn bearer_token(&self) -> Option<&str> {
        let token = self.authorization()?.strip_prefix("Bearer ")?;
        if token.is_empty() || token.bytes().any(|byte| byte <= 0x20 || byte >= 0x7F) {
            return None;
        }
        Some(token)
    }

    /// 依小寫標頭名稱取得已核准的自訂認證標頭。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(ExposeSecret::expose_secret)
    }

    pub(crate) fn from_header_map(map: &HeaderMap) -> Self {
        let mut headers = BTreeMap::new();
        let custom = map.keys().filter(|key| key.as_str().starts_with("x-"));
        for key in std::iter::once(&axum::http::header::AUTHORIZATION).chain(custom) {
            if headers.len() >= MAX_AUTH_HEADERS {
                break;
            }
            let lower = key.as_str();
            let mut values = map.get_all(key).iter();
            let Some(first) = values.next() else {
                continue;
            };
            if values.next().is_some() {
                continue;
            }
            let Ok(text) = first.to_str() else {
                continue;
            };
            if text.is_empty()
                || text.len() > MAX_AUTH_VALUE_LEN
                || text.chars().any(char::is_control)
            {
                continue;
            }
            headers.insert(lower.to_owned(), SecretString::from(text));
        }
        Self { headers }
    }
}

/// 應用層實作的請求身分驗證契約。未安裝驗證器時不允許掛載任何非公開端點。
pub trait Authenticator: Send + Sync + 'static {
    /// 依受控認證標頭與可信連線資訊驗證請求來源。
    fn authenticate<'a>(
        &'a self,
        headers: &'a AuthHeaders,
        client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>>;
}

/// 將標準非同步閉包或函式包裝為 [`Authenticator`] 的配接器。
pub struct AsyncAuthenticator<F>(F);

/// 以非同步函式或閉包建立 [`Authenticator`]，免除手動裝箱 `Pin<Box<dyn Future>>`。
///
/// ```
/// use ferrum_http::{ApiError, AuthHeaders, ClientInfo, Principal, authenticator_fn};
///
/// let auth = authenticator_fn(|headers: AuthHeaders, _client: ClientInfo| async move {
///     match headers.bearer_token() {
///         Some("secret") => Principal::new("user-1", []),
///         _ => Err(ApiError::unauthorized()),
///     }
/// });
/// # let _ = auth;
/// ```
pub fn authenticator_fn<F, Fut>(handler: F) -> AsyncAuthenticator<F>
where
    F: Fn(AuthHeaders, ClientInfo) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Principal, ApiError>> + Send + 'static,
{
    AsyncAuthenticator(handler)
}

impl<F, Fut> Authenticator for AsyncAuthenticator<F>
where
    F: Fn(AuthHeaders, ClientInfo) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Principal, ApiError>> + Send + 'static,
{
    fn authenticate<'a>(
        &'a self,
        headers: &'a AuthHeaders,
        client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin((self.0)(headers.clone(), client))
    }
}

fn valid_subject(subject: &str) -> bool {
    !subject.is_empty()
        && subject.len() <= MAX_SUBJECT_LEN
        && subject.bytes().all(|b| b.is_ascii_graphic())
}

pub(crate) fn valid_scope(scope: &str) -> bool {
    let mut bytes = scope.bytes();
    (1..=MAX_SCOPE_LEN).contains(&scope.len())
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b':' | b'-')
        })
}
