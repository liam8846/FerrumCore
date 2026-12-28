use std::any::TypeId;
use std::collections::BTreeMap;
use std::future::Future;

use axum::Extension;
use axum::body::Bytes;
use axum::extract::{Path, rejection::BytesRejection};
use axum::routing::post;
use serde::{Serialize, de::DeserializeOwned};

use super::dispatch::run_empty_post_context;
use super::{Endpoint, HttpMethod, route_error, validate_endpoint};
use crate::auth::{AuthRequirement, valid_scope};
use crate::context::{PathParams, Reply, RequestContext, RequestMeta};
use crate::{ApiError, RouteIssue, ServerError};

/// 尚未宣告存取權限的端點草稿。必須明確呼叫 [`EndpointDraft::public`]、
/// [`EndpointDraft::require_auth`] 或 [`EndpointDraft::require_scope`] 才能轉為可登錄的 [`Endpoint`]。
///
/// ```compile_fail
/// # fn main() -> Result<(), ferrum_http::ServerError> {
/// use ferrum_http::{Application, Endpoint, Reply};
/// use ferrum_kernel::{ModuleDescriptor, Version};
/// let module = ModuleDescriptor::new("demo".parse()?, "範例", Version::new(1, 0, 0), "示範")?;
/// let draft = Endpoint::get("demo.read", "/api/v1/read", |_| async { Ok(Reply::ok(1_u8)) })?;
/// let _app = Application::default().register(module, [draft])?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct EndpointDraft {
    inner: Endpoint,
}

impl EndpointDraft {
    pub(super) fn new(inner: Endpoint) -> Self {
        Self { inner }
    }

    /// 明確宣告此端點為公開存取，不需要身分驗證。
    pub fn public(mut self) -> Endpoint {
        self.inner.auth = AuthRequirement::Public;
        self.inner
    }

    /// 明確宣告此端點必須通過應用層 `Authenticator`、Cookie 或 JWT 驗證。
    pub fn require_auth(mut self) -> Endpoint {
        self.inner.auth = AuthRequirement::Authenticated;
        self.inner
    }

    /// 明確宣告此端點必須通過驗證且具備指定權限範圍（僅接受小寫英數與 `.`、`_`、`:`、`-`）。
    pub fn require_scope(mut self, scope: &'static str) -> Result<Endpoint, ServerError> {
        if !valid_scope(scope) {
            return Err(route_error(
                RouteIssue::InvalidScope,
                self.inner.id,
                self.inner.path,
            ));
        }
        self.inner.auth = AuthRequirement::Scope(scope);
        Ok(self.inner)
    }
}

impl Endpoint {
    /// 建立 `GET` 唯讀端點草稿，支援靜態路徑與 `{param}` 動態路徑參數。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply};
    /// let ep = Endpoint::get("demo.read", "/api/v1/items/{id}", |ctx| async move {
    ///     let _id = ctx.param("id");
    ///     Ok(Reply::ok(1_u8))
    /// })?
    /// .public();
    /// assert_eq!(ep.method(), HttpMethod::Get);
    /// assert!(!ep.has_request_body());
    /// # Ok(())
    /// # }
    /// ```
    pub fn get<O, F, Fut>(
        id: &'static str,
        path: &'static str,
        handler: F,
    ) -> Result<EndpointDraft, ServerError>
    where
        O: Serialize + Send + 'static,
        F: Fn(RequestContext) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<Reply<O>, ApiError>> + Send + 'static,
    {
        Self::query(HttpMethod::Get, id, path, handler)
    }

    /// 建立 `DELETE` 刪除端點草稿，支援靜態路徑與 `{param}` 動態路徑參數。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply, SuccessStatus};
    /// let ep = Endpoint::delete("demo.remove", "/api/v1/items/{id}", |_ctx| async move {
    ///     Ok(Reply::no_content())
    /// })?
    /// .require_auth()
    /// .with_success_status(SuccessStatus::NoContent);
    /// assert_eq!(ep.method(), HttpMethod::Delete);
    /// assert!(!ep.has_request_body());
    /// # Ok(())
    /// # }
    /// ```
    pub fn delete<O, F, Fut>(
        id: &'static str,
        path: &'static str,
        handler: F,
    ) -> Result<EndpointDraft, ServerError>
    where
        O: Serialize + Send + 'static,
        F: Fn(RequestContext) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<Reply<O>, ApiError>> + Send + 'static,
    {
        Self::query(HttpMethod::Delete, id, path, handler)
    }

    /// 建立接收 JSON 請求本文的 `POST` 端點草稿。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply};
    /// let ep = Endpoint::post("demo.create", "/api/v1/items", |_ctx, body: u8| async move {
    ///     Ok(Reply::created(body))
    /// })?
    /// .public();
    /// assert_eq!(ep.method(), HttpMethod::Post);
    /// assert!(ep.has_request_body());
    /// # Ok(())
    /// # }
    /// ```
    pub fn post<I, O, F, Fut>(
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
        Self::json(HttpMethod::Post, id, path, handler)
    }

    /// 建立接收 JSON 請求本文的 `PUT` 端點草稿。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply};
    /// let ep = Endpoint::put("demo.replace", "/api/v1/items/{id}", |_ctx, body: u8| async move {
    ///     Ok(Reply::ok(body))
    /// })?
    /// .public();
    /// assert_eq!(ep.method(), HttpMethod::Put);
    /// assert!(ep.has_request_body());
    /// # Ok(())
    /// # }
    /// ```
    pub fn put<I, O, F, Fut>(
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
        Self::json(HttpMethod::Put, id, path, handler)
    }

    /// 建立接收 JSON 請求本文的 `PATCH` 端點草稿。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply};
    /// let ep = Endpoint::patch("demo.modify", "/api/v1/items/{id}", |_ctx, body: u8| async move {
    ///     Ok(Reply::ok(body))
    /// })?
    /// .public();
    /// assert_eq!(ep.method(), HttpMethod::Patch);
    /// assert!(ep.has_request_body());
    /// # Ok(())
    /// # }
    /// ```
    pub fn patch<I, O, F, Fut>(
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
        Self::json(HttpMethod::Patch, id, path, handler)
    }

    /// 建立不接受請求本文的 `POST` 命令端點草稿。非空本文回傳 `400`，超額本文回傳 `413`。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Endpoint, HttpMethod, Reply};
    /// let ep = Endpoint::post_empty("demo.trigger", "/api/v1/items/{id}/run", |ctx| async move {
    ///     let _id = ctx.param("id");
    ///     Ok(Reply::no_content())
    /// })?
    /// .require_auth();
    /// assert_eq!(ep.method(), HttpMethod::Post);
    /// assert!(!ep.has_request_body());
    /// # Ok(())
    /// # }
    /// ```
    pub fn post_empty<O, F, Fut>(
        id: &'static str,
        path: &'static str,
        handler: F,
    ) -> Result<EndpointDraft, ServerError>
    where
        O: Serialize + Send + 'static,
        F: Fn(RequestContext) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<Reply<O>, ApiError>> + Send + 'static,
    {
        validate_endpoint(HttpMethod::Post, id, path, true)?;
        let router = if path.contains('{') {
            let action = move |meta: Option<Extension<RequestMeta>>,
                               Path(params): Path<BTreeMap<String, String>>,
                               body: Result<Bytes, BytesRejection>| {
                let handler = handler.clone();
                async move { run_empty_post_context(meta, PathParams(params), body, handler).await }
            };
            post(action)
        } else {
            let action = move |meta: Option<Extension<RequestMeta>>,
                               body: Result<Bytes, BytesRejection>| {
                let handler = handler.clone();
                async move { run_empty_post_context(meta, PathParams::default(), body, handler).await }
            };
            post(action)
        };
        Ok(EndpointDraft::new(Self::new_entry(
            HttpMethod::Post,
            id,
            path,
            router,
            (TypeId::of::<()>(), TypeId::of::<O>()),
            false,
        )))
    }
}
