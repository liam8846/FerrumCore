mod credentials;
mod dispatch;
mod draft;
use dispatch::{run_json_context, run_query_context};
pub use draft::EndpointDraft;
use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::{self, Write};

use axum::Extension;
use axum::Json;
use axum::extract::{Path, rejection::JsonRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, delete, get, patch, post, put};
use ferrum_kernel::CapabilityId;
use serde::{Serialize, de::DeserializeOwned};

use crate::auth::{AuthRequirement, valid_scope};
use crate::context::{PathParams, Reply, RequestContext, RequestMeta, SuccessStatus};
use crate::{ApiError, CookiePolicy, RouteDiagnostic, RouteIssue, ServerError};

#[cfg(test)]
pub(crate) const BODY_LIMIT: usize = 16 * 1024;
pub(crate) const MAX_REQUEST_LIMIT: usize = 1024 * 1024;
pub(crate) const MAX_RESPONSE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct BodyConsumed;

fn consumed(mut response: Response) -> Response {
    response.extensions_mut().insert(BodyConsumed);
    response
}

struct Output {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn encode(value: impl Serialize) -> Response {
    encode_value(value, SuccessStatus::Ok, BODY_LIMIT)
}

fn encode_value<O: Serialize>(value: O, status: SuccessStatus, limit: usize) -> Response {
    if status == SuccessStatus::NoContent {
        return StatusCode::NO_CONTENT.into_response();
    }
    let mut output = Output {
        bytes: Vec::with_capacity(limit.min(256)),
        limit,
    };
    if serde_json::to_writer(&mut output, &value).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    (
        status.status_code(),
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        output.bytes,
    )
        .into_response()
}

fn encode_reply<O: Serialize>(reply: Reply<O>, limit: usize) -> Response {
    let (status, body, headers, cookies) = reply.into_parts();
    let mut response = if status == SuccessStatus::NoContent {
        StatusCode::NO_CONTENT.into_response()
    } else if let Some(value) = body {
        encode_value(value, status, limit)
    } else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if response.status().is_success() {
        if !cookies.is_empty() {
            response.extensions_mut().insert(cookies);
        }
        for (name, value) in headers {
            if let Ok(header_value) = axum::http::HeaderValue::from_str(&value) {
                response
                    .headers_mut()
                    .insert(name.header_name(), header_value);
            }
        }
    }
    response
}

/// 公開 API 路由允許使用的 HTTP 方法。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum HttpMethod {
    /// 唯讀查詢操作。
    Get,
    /// 建立或非冪等 JSON 操作。
    Post,
    /// 完整資源更新。
    Put,
    /// 部分資源更新。
    Patch,
    /// 刪除資源。
    Delete,
}

impl HttpMethod {
    /// 回傳大寫標準 HTTP 方法字串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

/// 已明確宣告存取權限的 API 操作端點，可直接登錄至 [`crate::Application`]。
#[derive(Clone)]
pub struct Endpoint {
    method: HttpMethod,
    id: &'static str,
    path: &'static str,
    handler: MethodRouter,
    types: (TypeId, TypeId),
    has_body: bool,
    max_request_bytes: Option<usize>,
    pub(crate) min_response_bytes: usize,
    max_response_bytes: Option<usize>,
    success_status: SuccessStatus,
    jwt: Option<AuthRequirement>,
    auth: AuthRequirement,
    cookies: Option<CookiePolicy>,
}

impl Endpoint {
    /// 建立攜帶完整 [`RequestContext`] 與型別化 [`Reply`] 的 JSON 寫入端點草稿，
    /// 支援 `POST`、`PUT`、`PATCH` 及 `{param}` 動態路徑參數與查詢參數。
    /// 請求型別應以 Serde 拒絕未知欄位，預設輸入上限為 16 KiB。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply, RequestContext, SuccessStatus};
    /// let ep = Endpoint::json(
    ///     HttpMethod::Put,
    ///     "demo.update",
    ///     "/api/v2/items/{id}",
    ///     |ctx: RequestContext, body: u8| async move {
    ///         let _id = ctx.param("id");
    ///         Ok(Reply::ok(body))
    ///     },
    /// )?
    /// .public()
    /// .with_success_status(SuccessStatus::Ok);
    /// assert_eq!(ep.method(), HttpMethod::Put);
    /// # Ok(())
    /// # }
    /// ```
    pub fn json<I, O, F, Fut>(
        method: HttpMethod,
        id: &'static str,
        path: &'static str,
        handler: F,
    ) -> Result<EndpointDraft, ServerError>
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + Send + 'static,
        F: Fn(RequestContext, I) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<Reply<O>, ApiError>> + Send + 'static,
    {
        validate_endpoint(
            method,
            id,
            path,
            matches!(
                method,
                HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
            ),
        )?;
        let router = if path.contains('{') {
            let action = move |meta: Option<Extension<RequestMeta>>,
                               Path(params): Path<BTreeMap<String, String>>,
                               value: Result<Json<I>, JsonRejection>| {
                let handler = handler.clone();
                async move { run_json_context(meta, PathParams(params), value, handler).await }
            };
            write_method_router(method, action)?
        } else {
            let action = move |meta: Option<Extension<RequestMeta>>,
                               value: Result<Json<I>, JsonRejection>| {
                let handler = handler.clone();
                async move { run_json_context(meta, PathParams::default(), value, handler).await }
            };
            write_method_router(method, action)?
        };
        Ok(EndpointDraft::new(Self::new_entry(
            method,
            id,
            path,
            router,
            (TypeId::of::<I>(), TypeId::of::<O>()),
            true,
        )))
    }

    /// 建立攜帶完整 [`RequestContext`] 與 [`Reply`] 的無請求本文端點草稿（支援 `GET` 或 `DELETE`）。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply, SuccessStatus};
    /// let ep = Endpoint::query(
    ///     HttpMethod::Delete,
    ///     "demo.remove",
    ///     "/api/v1/items/{id}",
    ///     |_ctx| async move { Ok(Reply::no_content()) },
    /// )?
    /// .require_auth()
    /// .with_success_status(SuccessStatus::NoContent);
    /// assert_eq!(ep.success_status(), SuccessStatus::NoContent);
    /// # Ok(())
    /// # }
    /// ```
    pub fn query<O, F, Fut>(
        method: HttpMethod,
        id: &'static str,
        path: &'static str,
        handler: F,
    ) -> Result<EndpointDraft, ServerError>
    where
        O: Serialize + Send + 'static,
        F: Fn(RequestContext) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<Reply<O>, ApiError>> + Send + 'static,
    {
        validate_endpoint(
            method,
            id,
            path,
            matches!(method, HttpMethod::Get | HttpMethod::Delete),
        )?;
        let router = if path.contains('{') {
            let action =
                move |meta: Option<Extension<RequestMeta>>,
                      Path(params): Path<BTreeMap<String, String>>| {
                    let handler = handler.clone();
                    async move { run_query_context(meta, PathParams(params), handler).await }
                };
            read_method_router(method, action)?
        } else {
            let action = move |meta: Option<Extension<RequestMeta>>| {
                let handler = handler.clone();
                async move { run_query_context(meta, PathParams::default(), handler).await }
            };
            read_method_router(method, action)?
        };
        Ok(EndpointDraft::new(Self::new_entry(
            method,
            id,
            path,
            router,
            (TypeId::of::<()>(), TypeId::of::<O>()),
            false,
        )))
    }

    pub(super) fn new_entry(
        method: HttpMethod,
        id: &'static str,
        path: &'static str,
        handler: MethodRouter,
        types: (TypeId, TypeId),
        has_body: bool,
    ) -> Self {
        Self {
            method,
            id,
            path,
            handler,
            types,
            has_body,
            max_request_bytes: None,
            min_response_bytes: 0,
            max_response_bytes: None,
            success_status: SuccessStatus::Ok,
            jwt: None,
            auth: AuthRequirement::Public,
            cookies: None,
        }
    }

    /// 進一步收緊此端點的存取條件，要求具備指定權限範圍（僅接受小寫英數與 `.`、`_`、`:`、`-`）。
    /// 不會將已受保護端點降級為公開存取。
    pub fn require_scope(mut self, scope: &'static str) -> Result<Self, ServerError> {
        if !valid_scope(scope) {
            return Err(route_error(RouteIssue::InvalidScope, self.id, self.path));
        }
        self.auth = AuthRequirement::Scope(scope);
        Ok(self)
    }

    /// 此端點要求的存取驗證層級。
    pub fn auth(&self) -> AuthRequirement {
        self.auth
    }

    /// 宣告端點的 Cookie 政策。空政策、重複宣告或在 GET 宣告寫入會回傳錯誤。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use ferrum_http::{CookieName, CookiePolicy, Endpoint, Reply};
    /// let endpoint = Endpoint::post("demo.login", "/api/v1/login", |_, value: u8| async move { Ok(Reply::ok(value)) })?
    ///     .public()
    ///     .with_cookie_policy(CookiePolicy::default().write(
    ///         CookieName::new("__Host-session").map_err(|_| "Cookie 名稱無效")?,
    ///     ))?;
    /// assert!(endpoint.cookie_policy().is_some());
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_cookie_policy(mut self, policy: CookiePolicy) -> Result<Self, ServerError> {
        if self.cookies.is_some()
            || (self.accepts_jwt()
                && (self.method != HttpMethod::Get
                    || policy.credential().is_none()
                    || policy.can_write()))
            || policy.is_empty()
            || (self.method == HttpMethod::Get && policy.can_write())
        {
            return Err(route_error(
                RouteIssue::InvalidCookiePolicy,
                self.id,
                self.path,
            ));
        }
        self.cookies = Some(policy);
        Ok(self)
    }

    /// 取得端點宣告的 Cookie 政策。
    pub fn cookie_policy(&self) -> Option<&CookiePolicy> {
        self.cookies.as_ref()
    }

    /// 覆寫此端點的請求本文位元組上限（須介於 1 KiB 至 1 MiB）。
    pub fn with_max_request_bytes(mut self, bytes: usize) -> Result<Self, ServerError> {
        if !(1024..=MAX_REQUEST_LIMIT).contains(&bytes) {
            return Err(size_limit_error(self.id, self.path, "max_request_bytes"));
        }
        self.max_request_bytes = Some(bytes);
        Ok(self)
    }

    /// 宣告完整 JSON 回應所需的最低容量。超過硬上限時拒絕宣告，
    /// 啟動與重載時若有效回應上限不足則拒絕整份設定。
    ///
    /// ```
    /// # fn example(endpoint: ferrum_http::Endpoint) {
    /// assert!(endpoint.with_min_response_bytes(4096).is_ok());
    /// # }
    /// ```
    pub fn with_min_response_bytes(mut self, bytes: usize) -> Result<Self, ServerError> {
        if !(1..=MAX_RESPONSE_LIMIT).contains(&bytes) {
            return Err(size_limit_error(self.id, self.path, "min_response_bytes"));
        }
        self.min_response_bytes = bytes;
        Ok(self)
    }

    /// 覆寫此端點的 JSON 回應位元組上限（須介於 1 KiB 至 4 MiB）。
    pub fn with_max_response_bytes(mut self, bytes: usize) -> Result<Self, ServerError> {
        if !(1024..=MAX_RESPONSE_LIMIT).contains(&bytes) {
            return Err(size_limit_error(self.id, self.path, "max_response_bytes"));
        }
        self.max_response_bytes = Some(bytes);
        Ok(self)
    }

    /// 宣告此端點的預期成功 HTTP 狀態碼，供 OpenAPI 契約輸出使用。
    pub fn with_success_status(mut self, status: SuccessStatus) -> Self {
        self.success_status = status;
        self
    }

    /// 此端點是否預期接收 JSON 請求本文。
    pub fn has_request_body(&self) -> bool {
        self.has_body
    }

    /// 此端點對應的 HTTP 方法。
    pub fn method(&self) -> HttpMethod {
        self.method
    }

    /// 公開契約共用的唯一操作識別。
    pub fn id(&self) -> &'static str {
        self.id
    }

    /// 已核對版本與語法的公開路徑模板。
    pub fn path(&self) -> &'static str {
        self.path
    }

    /// 此端點宣告的成功 HTTP 狀態碼。
    pub fn success_status(&self) -> SuccessStatus {
        self.success_status
    }

    /// 單一端點覆寫的請求本文上限（未指定時沿用設定檔）。
    pub fn max_request_bytes(&self) -> Option<usize> {
        self.max_request_bytes
    }

    /// 單一端點覆寫的回應本文上限（未指定時沿用設定檔）。
    pub fn max_response_bytes(&self) -> Option<usize> {
        self.max_response_bytes
    }

    /// 驗證契約描述與實際處理器的輸入輸出型別一致。
    pub fn matches<I: 'static, O: 'static>(&self) -> bool {
        self.types == (TypeId::of::<I>(), TypeId::of::<O>())
    }

    /// 僅供契約轉接器與同一份 Axum 操作組裝使用。實際服務須經由應用接收層執行。
    pub fn contract_router(&self) -> MethodRouter {
        self.handler.clone()
    }
}

fn route_error(issue: RouteIssue, id: &'static str, path: &'static str) -> ServerError {
    ServerError::invalid_route(
        RouteDiagnostic::new(issue)
            .with_endpoint(id)
            .with_path(path),
    )
}

fn size_limit_error(id: &'static str, path: &'static str, field: &'static str) -> ServerError {
    ServerError::invalid_route(
        RouteDiagnostic::new(RouteIssue::InvalidSizeLimit)
            .with_endpoint(id)
            .with_path(path)
            .with_field(field),
    )
}

fn validate_endpoint(
    method: HttpMethod,
    id: &'static str,
    path: &'static str,
    method_allowed: bool,
) -> Result<(), ServerError> {
    if id.parse::<CapabilityId>().is_err() {
        return Err(route_error(RouteIssue::InvalidEndpointId, id, path));
    }
    if !method_allowed {
        return Err(route_error(RouteIssue::InvalidMethod, id, path));
    }
    if !valid_route(method, id, path) {
        return Err(route_error(RouteIssue::InvalidPath, id, path));
    }
    Ok(())
}

fn write_method_router<H, T>(method: HttpMethod, handler: H) -> Result<MethodRouter, ServerError>
where
    H: axum::handler::Handler<T, ()>,
    T: 'static,
{
    match method {
        HttpMethod::Post => Ok(post(handler)),
        HttpMethod::Put => Ok(put(handler)),
        HttpMethod::Patch => Ok(patch(handler)),
        _ => Err(ServerError::invalid_route(RouteDiagnostic::new(
            RouteIssue::InvalidMethod,
        ))),
    }
}

fn read_method_router<H, T>(method: HttpMethod, handler: H) -> Result<MethodRouter, ServerError>
where
    H: axum::handler::Handler<T, ()>,
    T: 'static,
{
    match method {
        HttpMethod::Get => Ok(get(handler)),
        HttpMethod::Delete => Ok(delete(handler)),
        _ => Err(ServerError::invalid_route(RouteDiagnostic::new(
            RouteIssue::InvalidMethod,
        ))),
    }
}

fn valid_route(method: HttpMethod, id: &str, path: &str) -> bool {
    valid_path(path) || crate::SessionRoute::allows(method, id, path)
}

pub(crate) fn valid_path(path: &str) -> bool {
    if path.len() > 128 {
        return false;
    }
    let Some(rest) = path.strip_prefix("/api/v") else {
        return false;
    };
    let Some((version, suffix)) = rest.split_once('/') else {
        return false;
    };
    if !valid_api_version(version) || suffix.is_empty() {
        return false;
    }
    let mut segments = 0usize;
    let mut params = BTreeSet::new();
    for part in suffix.split('/') {
        segments += 1;
        if part.is_empty() || segments > 16 {
            return false;
        }
        if let Some(name) = part.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            if !valid_param(name) || params.len() >= 4 || !params.insert(name) {
                return false;
            }
        } else if !part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return false;
        }
    }
    true
}

fn valid_api_version(version: &str) -> bool {
    matches!(
        version.as_bytes(),
        [b'1'..=b'9'] | [b'1'..=b'9', b'0'..=b'9']
    )
}

fn valid_param(name: &str) -> bool {
    let mut bytes = name.bytes();
    (1..=32).contains(&name.len())
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
