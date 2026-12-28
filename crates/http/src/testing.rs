use std::net::{IpAddr, Ipv4Addr};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, header};
use ferrum_config::{Loader, Settings, Source};
use ferrum_observability::Identifiers;
use serde::{Serialize, de::DeserializeOwned};

use crate::endpoint::MAX_RESPONSE_LIMIT;
use crate::service::Service;
use crate::{Application, ServerError};

#[cfg(test)]
mod tests;

/// 記憶體內測試專用的 HTTP 請求建構器。內部仍經由正式接收閘道執行全部安全檢查。
#[derive(Clone, Debug)]
pub struct TestRequest {
    method: Method,
    path: String,
    host: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl TestRequest {
    fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            host: Some("localhost".to_owned()),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// 建立 `GET` 測試請求（預設帶 `Host: localhost`）。
    pub fn get(path: impl Into<String>) -> Self {
        Self::new(Method::GET, path)
    }

    /// 建立 `POST` 測試請求（預設帶 `Host: localhost`）。
    pub fn post(path: impl Into<String>) -> Self {
        Self::new(Method::POST, path)
    }

    /// 建立 `PUT` 測試請求（預設帶 `Host: localhost`）。
    pub fn put(path: impl Into<String>) -> Self {
        Self::new(Method::PUT, path)
    }

    /// 建立 `PATCH` 測試請求（預設帶 `Host: localhost`）。
    pub fn patch(path: impl Into<String>) -> Self {
        Self::new(Method::PATCH, path)
    }

    /// 建立 `DELETE` 測試請求（預設帶 `Host: localhost`）。
    pub fn delete(path: impl Into<String>) -> Self {
        Self::new(Method::DELETE, path)
    }

    /// 建立 `OPTIONS` 測試請求（預設帶 `Host: localhost`）。
    pub fn options(path: impl Into<String>) -> Self {
        Self::new(Method::OPTIONS, path)
    }

    /// 覆寫 `Host` 標頭值。
    pub fn host(mut self, host: impl Into<String>) -> Self {
        self.host = Some(host.into());
        self
    }

    /// 移除 `Host` 標頭以測試主機白名單拒絕路徑。
    pub fn without_host(mut self) -> Self {
        self.host = None;
        self
    }

    /// 附加單一標頭欄位。無效標頭將於送出時回傳 [`ServerError::Argument`]。
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// 附加 `Authorization: Bearer <token>` 標頭。
    pub fn bearer(self, token: &str) -> Self {
        self.header("authorization", format!("Bearer {token}"))
    }

    /// 以 JSON 編碼請求本文並自動附加 `Content-Type: application/json`。
    pub fn json<T: Serialize>(mut self, value: &T) -> Result<Self, ServerError> {
        let bytes = serde_json::to_vec(value).map_err(|_| ServerError::Argument)?;
        self.headers
            .push(("content-type".to_owned(), "application/json".to_owned()));
        self.body = bytes;
        Ok(self)
    }

    /// 設定原始請求本文位元組。
    pub fn raw_body(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.body = bytes.into();
        self
    }

    fn into_http_request(self) -> Result<Request<Body>, ServerError> {
        let mut builder = Request::builder().method(self.method).uri(self.path);
        if let Some(host) = self.host {
            let value = HeaderValue::from_str(&host).map_err(|_| ServerError::Argument)?;
            builder = builder.header(header::HOST, value);
        }
        for (name, value) in self.headers {
            let key = HeaderName::from_bytes(name.as_bytes()).map_err(|_| ServerError::Argument)?;
            let val = HeaderValue::from_str(&value).map_err(|_| ServerError::Argument)?;
            builder = builder.header(key, val);
        }
        builder
            .body(Body::from(self.body))
            .map_err(|_| ServerError::Argument)
    }
}

/// 記憶體內測試回應快照，不對外暴露底層 HTTP 框架型別。
#[derive(Clone, Debug)]
pub struct TestResponse {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl TestResponse {
    /// 取得 HTTP 狀態碼數值。
    pub fn status(&self) -> u16 {
        self.status
    }

    /// 依名稱取得首筆回應標頭文字值。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// 依名稱取得全部同名回應標頭文字值（如多筆 `Set-Cookie`）。
    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect()
    }

    /// 取得已依回應上限讀取的原始本文位元組。
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// 將回應本文解析為指定 JSON 型別。
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// 將回應本文解析為通用 [`serde_json::Value`]。
    pub fn json_value(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }
}

/// 供整合測試使用的記憶體內服務執行器。完整保留正式安全管線，僅略過實體 TCP 監聽。
///
/// 僅應於 `[dev-dependencies]` 啟用 `test-support` feature，禁止編入正式執行檔。
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), ferrum_http::ServerError> {
/// use ferrum_http::{Application, TestRequest, TestService};
/// let service = TestService::start_from_toml(Application::default(), "").await?;
/// let response = service.send(TestRequest::get("/health/ready")).await?;
/// assert_eq!(response.status(), 200);
/// service.shutdown().await
/// # }
/// ```
pub struct TestService {
    service: Service,
}

impl TestService {
    /// 以已驗證的 [`Settings`] 啟動記憶體內服務。
    pub async fn start(application: Application, settings: Settings) -> Result<Self, ServerError> {
        let end = tokio::time::Instant::now() + settings.prepare_timeout();
        let service = Service::start_until(application, settings, end).await?;
        Ok(Self { service })
    }

    /// 由 TOML 字串載入設定並啟動記憶體內服務。
    pub async fn start_from_toml(
        application: Application,
        toml: &str,
    ) -> Result<Self, ServerError> {
        let settings = parse_settings(toml)?;
        Self::start(application, settings).await
    }

    /// 以預設回送來源 `127.0.0.1` 派送請求並通過正式接收閘道。
    pub async fn send(&self, request: TestRequest) -> Result<TestResponse, ServerError> {
        self.send_from(IpAddr::V4(Ipv4Addr::LOCALHOST), request)
            .await
    }

    /// 以指定對端 IP 派送請求（可驗證可信代理、限流與來源拒絕邊界）。
    pub async fn send_from(
        &self,
        peer_ip: IpAddr,
        request: TestRequest,
    ) -> Result<TestResponse, ServerError> {
        let http_request = request.into_http_request()?;
        let ids = Identifiers::issue().map_err(|_| ServerError::State)?;
        let response = self.service.gate.respond(http_request, ids, peer_ip).await;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), MAX_RESPONSE_LIMIT)
            .await
            .map_err(|_| ServerError::State)?;
        Ok(TestResponse {
            status,
            headers,
            body: bytes.to_vec(),
        })
    }

    /// 以已驗證的新 [`Settings`] 執行 `Prepare & Swap & Drain` 熱重載。
    pub async fn reload(&mut self, settings: Settings) -> Result<bool, ServerError> {
        self.service
            .reload_from(settings, tokio::time::Instant::now())
            .await
    }

    /// 由 TOML 字串載入候選設定並執行熱重載；驗證失敗時維持既有健康世代。
    pub async fn reload_from_toml(&mut self, toml: &str) -> Result<bool, ServerError> {
        let settings = parse_settings(toml)?;
        self.reload(settings).await
    }

    /// 依設定的排空期限關閉記憶體內服務。
    pub async fn shutdown(mut self) -> Result<(), ServerError> {
        self.service.shutdown().await
    }
}

fn parse_settings(raw: &str) -> Result<Settings, ServerError> {
    Ok(Loader::default().toml(Source::DefaultFile, raw)?.load()?)
}
