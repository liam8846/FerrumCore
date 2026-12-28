use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use axum::http::{StatusCode, header};
use ferrum_config::ModuleConfig;
use ferrum_error::error_code;
use ferrum_observability::Identifiers;
use serde::de::DeserializeOwned;

use crate::auth::Principal;
use crate::cookie::{CookieChanges, RequestCookies};
use crate::{ApiError, ClientInfo};
use crate::{CookieName, CookieValue};

mod query_de;
#[cfg(test)]
mod tests;

const QUERY_BYTES_LIMIT: usize = 2048;
const QUERY_PAIR_LIMIT: usize = 32;

/// 已驗證之動態路徑參數唯讀映射。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PathParams(pub(crate) BTreeMap<String, String>);

impl PathParams {
    /// 依路徑模板中的參數名稱取得字串值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// 是否未包含任何動態路徑參數。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 取得動態路徑參數數量。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 依名稱解析單一動態路徑參數為指定型別，缺鍵或格式錯誤皆回傳固定 `400` 而不外洩原始值。
    ///
    /// ```
    /// use ferrum_http::PathParams;
    /// let params = PathParams::default();
    /// assert!(params.parse_as::<u64>("id").is_err());
    /// ```
    pub fn parse_as<T: FromStr>(&self, name: &str) -> Result<T, ApiError> {
        let Some(raw) = self.get(name) else {
            return Err(ApiError::bad_request());
        };
        raw.parse::<T>().map_err(|_| ApiError::bad_request())
    }
}

/// 已解碼且受容量與字元限制的查詢參數唯讀映射。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QueryParams(BTreeMap<String, String>);

impl QueryParams {
    /// 依查詢參數名稱取得已解碼字串值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// 是否未包含任何查詢參數。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 取得查詢參數項目數量。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 依名稱解析單一查詢參數為指定型別，缺鍵時回傳 `None`，格式錯誤回傳 `400`。
    pub fn parse_as<T: FromStr>(&self, name: &str) -> Result<Option<T>, ApiError> {
        let Some(raw) = self.get(name) else {
            return Ok(None);
        };
        raw.parse::<T>()
            .map(Some)
            .map_err(|_| ApiError::bad_request())
    }

    /// 將全部查詢參數反序列化為強型別結構，未知欄位或型別錯誤回傳 `400`。
    pub fn deserialize<T: DeserializeOwned>(&self) -> Result<T, ApiError> {
        query_de::deserialize(&self.0).map_err(|()| ApiError::bad_request())
    }

    pub(crate) fn parse(raw: Option<&str>) -> Result<Self, StatusCode> {
        let Some(raw) = raw else {
            return Ok(Self::default());
        };
        if raw.is_empty() {
            return Ok(Self::default());
        }
        if raw.len() > QUERY_BYTES_LIMIT {
            return Err(StatusCode::BAD_REQUEST);
        }
        let mut map = BTreeMap::new();
        for pair in raw.split('&') {
            if pair.is_empty() || map.len() >= QUERY_PAIR_LIMIT {
                return Err(StatusCode::BAD_REQUEST);
            }
            let (raw_key, raw_val) = pair.split_once('=').unwrap_or((pair, ""));
            let key = decode_component(raw_key)?;
            let value = decode_component(raw_val)?;
            if key.is_empty() || map.insert(key, value).is_some() {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
        Ok(Self(map))
    }
}

fn decode_component(raw: &str) -> Result<String, StatusCode> {
    let mut bytes = raw.as_bytes().iter().copied();
    let mut out = Vec::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let hi = bytes
                    .next()
                    .and_then(hex_nibble)
                    .ok_or(StatusCode::BAD_REQUEST)?;
                let lo = bytes
                    .next()
                    .and_then(hex_nibble)
                    .ok_or(StatusCode::BAD_REQUEST)?;
                let decoded = (hi << 4) | lo;
                if decoded < 0x20 || decoded == 0x7f {
                    return Err(StatusCode::BAD_REQUEST);
                }
                out.push(decoded);
            }
            b if b < 0x20 || b == 0x7f => return Err(StatusCode::BAD_REQUEST),
            b => out.push(b),
        }
    }
    let text = String::from_utf8(out).map_err(|_| StatusCode::BAD_REQUEST)?;
    if text.chars().any(char::is_control) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(text)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 端點允許回傳的成功 HTTP 狀態碼子集。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SuccessStatus {
    /// `200 OK`。
    #[default]
    Ok,
    /// `201 Created`。
    Created,
    /// `202 Accepted`。
    Accepted,
    /// `204 No Content`。
    NoContent,
}

impl SuccessStatus {
    /// 取得對應的 Axum HTTP 狀態碼。
    pub fn status_code(self) -> StatusCode {
        match self {
            Self::Ok => StatusCode::OK,
            Self::Created => StatusCode::CREATED,
            Self::Accepted => StatusCode::ACCEPTED,
            Self::NoContent => StatusCode::NO_CONTENT,
        }
    }

    /// 取得數值形式之 HTTP 狀態碼。
    pub fn as_u16(self) -> u16 {
        self.status_code().as_u16()
    }
}

/// 端點成功回應允許附帶的受控標頭清單。安全性相關標頭仍由閘道統一強制套用。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ResponseHeader {
    /// 資源建立或參考位置 URI（`Location`）。
    Location,
    /// 資源實體標籤（`ETag`）。
    ETag,
    /// 關聯資源與分頁連結（`Link`）。
    Link,
    /// 建議重試等待時間（`Retry-After`）。
    RetryAfter,
}

impl ResponseHeader {
    pub(crate) fn header_name(self) -> header::HeaderName {
        match self {
            Self::Location => header::LOCATION,
            Self::ETag => header::ETAG,
            Self::Link => header::LINK,
            Self::RetryAfter => header::RETRY_AFTER,
        }
    }
}

/// 端點處理器回傳的具型別成功回應，支援指定安全成功狀態碼、受控標頭與選配 JSON 本文。
///
/// ```
/// use ferrum_http::{Reply, ResponseHeader, SuccessStatus};
/// let created = Reply::created("item-1")
///     .with_header(ResponseHeader::Location, "/api/v1/items/item-1");
/// assert!(created.is_ok());
/// let empty = Reply::no_content();
/// assert_eq!(empty.status(), SuccessStatus::NoContent);
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reply<O> {
    cookies: CookieChanges,
    status: SuccessStatus,
    body: Option<O>,
    headers: Vec<(ResponseHeader, String)>,
}

type ReplyHeaders = Vec<(ResponseHeader, String)>;

impl<O> Reply<O> {
    /// 回傳 `200 OK` 與 JSON 本文。
    pub fn ok(body: O) -> Self {
        Self {
            cookies: CookieChanges::default(),
            status: SuccessStatus::Ok,
            body: Some(body),
            headers: Vec::new(),
        }
    }

    /// 回傳 `201 Created` 與 JSON 本文。
    pub fn created(body: O) -> Self {
        Self {
            cookies: CookieChanges::default(),
            status: SuccessStatus::Created,
            body: Some(body),
            headers: Vec::new(),
        }
    }

    /// 回傳 `202 Accepted` 與 JSON 本文。
    pub fn accepted(body: O) -> Self {
        Self {
            cookies: CookieChanges::default(),
            status: SuccessStatus::Accepted,
            body: Some(body),
            headers: Vec::new(),
        }
    }

    /// 附加單一受控成功回應標頭，拒絕空白、超長、控制字元與重複標頭。
    pub fn with_header(
        mut self,
        name: ResponseHeader,
        value: impl Into<String>,
    ) -> Result<Self, ApiError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 512
            || !value.bytes().all(|byte| (0x20..=0x7E).contains(&byte))
            || self.headers.len() >= 8
            || self.headers.iter().any(|(existing, _)| *existing == name)
        {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                error_code!("http.internal"),
            ));
        }
        self.headers.push((name, value));
        Ok(self)
    }

    /// 附加簽發操作。名稱須在端點可寫清單內，效期須為 1 秒至 30 天的整數秒。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ApiError> {
    /// use ferrum_http::{CookieName, CookieValue, Reply};
    /// let reply = Reply::ok(42).with_cookie(
    ///     CookieName::new("__Host-session")?,
    ///     CookieValue::new("test-value")?,
    ///     std::time::Duration::from_secs(600),
    /// )?;
    /// assert_eq!(reply.body(), Some(&42));
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_cookie(
        mut self,
        name: CookieName,
        value: CookieValue,
        age: std::time::Duration,
    ) -> Result<Self, ApiError> {
        self.cookies.issue(name, value, age)?;
        Ok(self)
    }

    /// 附加清除操作。拒絕重複名稱或超過批次上限。
    pub fn clear_cookie(mut self, name: CookieName) -> Result<Self, ApiError> {
        self.cookies.clear(name)?;
        Ok(self)
    }

    /// 取得設定的成功狀態碼。
    pub fn status(&self) -> SuccessStatus {
        self.status
    }

    /// 取得成功回應的 JSON 本文參照（`204 No Content` 時為 `None`）。
    pub fn body(&self) -> Option<&O> {
        self.body.as_ref()
    }

    /// 取得將附加於成功回應的受控標頭清單。
    pub fn headers(&self) -> &[(ResponseHeader, String)] {
        &self.headers
    }

    pub(crate) fn into_parts(self) -> (SuccessStatus, Option<O>, ReplyHeaders, CookieChanges) {
        (self.status, self.body, self.headers, self.cookies)
    }
}

impl Reply<()> {
    /// 回傳無內容的 `204 No Content` 回應。
    pub fn no_content() -> Self {
        Self {
            cookies: CookieChanges::default(),
            status: SuccessStatus::NoContent,
            body: None,
            headers: Vec::new(),
        }
    }
}

/// 傳遞至端點處理器的唯讀請求上下文，包含關聯識別碼、可信來源、路徑與查詢參數、驗證主體及模組設定。
#[derive(Clone, Debug)]
pub struct RequestContext {
    mutation: Mutation,
    lifetime: crate::AuthenticationContext,
    cookies: RequestCookies,
    ids: Identifiers,
    client: ClientInfo,
    params: PathParams,
    query: QueryParams,
    principal: Option<Principal>,
    module_config: Option<Arc<ModuleConfig>>,
    typed_config: Option<crate::routes::TypedConfig>,
}

pub(crate) type Mutation = Arc<MutationState>;

#[derive(Debug, Default)]
pub(crate) struct MutationState {
    pub(crate) handler: std::sync::OnceLock<ferrum_error::ErrorCode>,
    pub(crate) authentication: std::sync::Mutex<Option<ferrum_error::ErrorCode>>,
}

impl MutationState {
    pub(crate) fn pending(&self) -> Option<ferrum_error::ErrorCode> {
        self.handler.get().copied().or_else(|| {
            *self
                .authentication
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
    }
}

impl RequestContext {
    /// 在可能提交寫入前登記結果未明的錯誤碼。僅首次登記有效，
    /// 外層逾時或取消時使用此碼，呼叫端須先查證再決定是否重試。
    ///
    /// ```
    /// # fn handler(ctx: &ferrum_http::RequestContext) {
    /// ctx.mark_mutation(ferrum_error::error_code!("order.result_unknown"));
    /// # }
    /// ```
    pub fn mark_mutation(&self, code: ferrum_error::ErrorCode) {
        let _ = self.mutation.handler.set(code);
    }

    /// 取得與驗證器共用的截止時間及取消通知。
    pub fn lifetime(&self) -> &crate::AuthenticationContext {
        &self.lifetime
    }

    /// 取得端點明確宣告可讀的受管理 Cookie 值。
    pub fn cookie(&self, name: &CookieName) -> Option<&CookieValue> {
        self.cookies.get(name.as_str())
    }

    /// 取得本次請求的內部識別與公開追蹤識別組合。
    pub fn ids(&self) -> Identifiers {
        self.ids
    }

    /// 取得本次請求之連字號 UUID 請求識別碼（與存取日誌及資料庫關聯一致）。
    pub fn request_id(&self) -> String {
        self.ids.request_id()
    }

    /// 取得本次請求之 32 字元小寫十六進位追蹤識別碼。
    pub fn trace_id(&self) -> String {
        self.ids.trace_id()
    }

    /// 取得經可信代理驗證後的來源與連線資訊。
    pub fn client(&self) -> ClientInfo {
        self.client
    }

    /// 取得動態路徑參數映射。
    pub fn params(&self) -> &PathParams {
        &self.params
    }

    /// 依名稱取得動態路徑參數字串。
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name)
    }

    /// 依名稱解析單一動態路徑參數為指定型別，缺鍵或格式錯誤皆回傳固定 `400` 而不外洩原始值。
    ///
    /// ```
    /// # fn handler(ctx: &ferrum_http::RequestContext) -> Result<u64, ferrum_http::ApiError> {
    /// ctx.param_parse("id")
    /// # }
    /// ```
    pub fn param_parse<T: FromStr>(&self, name: &str) -> Result<T, ApiError> {
        self.params.parse_as(name)
    }

    /// 取得已解析與驗證之查詢參數映射。
    pub fn queries(&self) -> &QueryParams {
        &self.query
    }

    /// 依名稱取得查詢參數值。
    pub fn query(&self, name: &str) -> Option<&str> {
        self.query.get(name)
    }

    /// 依名稱解析單一查詢參數為指定型別，缺鍵回傳 `None`，格式錯誤回傳 `400`。
    pub fn query_parse<T: FromStr>(&self, name: &str) -> Result<Option<T>, ApiError> {
        self.query.parse_as(name)
    }

    /// 將全部查詢參數反序列化為強型別結構，未知欄位或格式錯誤回傳 `400`。
    pub fn query_as<T: DeserializeOwned>(&self) -> Result<T, ApiError> {
        self.query.deserialize()
    }

    /// 取得已通過驗證之呼叫端主體（公開端點為 `None`）。
    pub fn principal(&self) -> Option<&Principal> {
        self.principal.as_ref()
    }

    /// 依當前生效設定世代反序列化所屬模組的強型別設定。
    pub fn module_config<T: DeserializeOwned>(&self) -> Result<Option<T>, ApiError> {
        let Some(config) = &self.module_config else {
            return Ok(None);
        };
        config.deserialize().map(Some).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                error_code!("config.invalid_document"),
            )
        })
    }
    /// 取得當前設定世代預先載入並快取的模組強型別設定。
    ///
    /// 若模組未註冊載入器或請求型別不符，回傳 `None`；設定內容不會在請求期間重複反序列化。
    pub fn typed_config<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.typed_config
            .as_deref()
            .and_then(|value| value.downcast_ref::<T>())
    }
}

#[derive(Clone)]
pub(crate) struct RequestMeta {
    pub(crate) mutation: Mutation,
    pub(crate) lifetime: crate::AuthenticationContext,
    pub(crate) cookies: RequestCookies,
    pub(crate) ids: Identifiers,
    pub(crate) client: ClientInfo,
    pub(crate) query: QueryParams,
    pub(crate) principal: Option<Principal>,
    pub(crate) module_config: Option<Arc<ModuleConfig>>,
    pub(crate) typed_config: Option<crate::routes::TypedConfig>,
    pub(crate) response_limit: usize,
}

impl RequestMeta {
    pub(crate) fn into_context(self, params: PathParams) -> RequestContext {
        RequestContext {
            mutation: self.mutation,
            lifetime: self.lifetime,
            cookies: self.cookies,
            ids: self.ids,
            client: self.client,
            params,
            query: self.query,
            principal: self.principal,
            module_config: self.module_config,
            typed_config: self.typed_config,
        }
    }
}
