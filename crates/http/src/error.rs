use std::fmt;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use ferrum_error::{ErrorCategory, ErrorCode, ErrorMetadata, FerrumError, Retry, error_code};
use ferrum_validation::ValidationErrors;

use crate::CookieName;
use crate::cookie::{CookieChanges, invalid_cookie_output};

mod diagnostic;
pub use diagnostic::{ModuleConfigDiagnostic, ModuleConfigIssue, RouteDiagnostic, RouteIssue};

#[cfg(test)]
mod tests;

/// 可安全回傳至 HTTP 用戶端的結構化業務與驗證錯誤，不含內部診斷字串。
#[derive(Clone, Debug)]
pub struct ApiError {
    pub(crate) cookies: CookieChanges,
    status: StatusCode,
    code: ErrorCode,
    validation: Option<ValidationErrors>,
}

impl ApiError {
    /// 建立固定 HTTP 狀態與穩定錯誤碼的公開錯誤。非 4xx/5xx 狀態會退回 500。
    pub fn new(status: StatusCode, code: ErrorCode) -> Self {
        let status = if status.is_client_error() || status.is_server_error() {
            status
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        Self {
            cookies: CookieChanges::default(),
            status,
            code,
            validation: None,
        }
    }

    /// 依 [`FerrumError`] 的語意分類映射至對應 HTTP 狀態碼，只保留穩定錯誤碼。
    pub fn from_error(error: &(impl FerrumError + ?Sized)) -> Self {
        let meta = error.metadata();
        let status = match meta.category() {
            ErrorCategory::Validation => StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCategory::Unauthenticated => StatusCode::UNAUTHORIZED,
            ErrorCategory::Forbidden => StatusCode::FORBIDDEN,
            ErrorCategory::NotFound => StatusCode::NOT_FOUND,
            ErrorCategory::Conflict => StatusCode::CONFLICT,
            ErrorCategory::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ErrorCategory::Timeout => StatusCode::GATEWAY_TIMEOUT,
            ErrorCategory::ResultUnknown
            | ErrorCategory::Unavailable
            | ErrorCategory::ResourceExhausted => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            cookies: CookieChanges::default(),
            status,
            code: meta.code(),
            validation: None,
        }
    }

    /// 建立 `400 Bad Request` 公開業務錯誤（錯誤碼 `http.invalid_request`）。
    pub fn bad_request() -> Self {
        Self::new(StatusCode::BAD_REQUEST, error_code!("http.invalid_request"))
    }

    /// 建立 `401 Unauthorized` 公開業務錯誤（錯誤碼 `http.unauthorized`）。
    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, error_code!("http.unauthorized"))
    }

    /// 建立 `403 Forbidden` 公開業務錯誤（錯誤碼 `http.forbidden`）。
    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, error_code!("http.forbidden"))
    }

    /// 建立 `404 Not Found` 公開業務錯誤（錯誤碼 `http.not_found`）。
    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, error_code!("http.not_found"))
    }

    /// 建立 `409 Conflict` 公開業務錯誤（錯誤碼 `http.conflict`）。
    pub fn conflict() -> Self {
        Self::new(StatusCode::CONFLICT, error_code!("http.conflict"))
    }

    /// 為應用的 4xx 錯誤附加 Cookie 清除操作。送出時須通過 CSRF 並有寫入權限。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ApiError> {
    /// use ferrum_http::{ApiError, CookieName};
    /// let error = ApiError::unauthorized().clear_cookie(CookieName::new("__Host-session")?)?;
    /// let _ = error;
    /// # Ok(())
    /// # }
    /// ```
    pub fn clear_cookie(mut self, name: CookieName) -> Result<Self, ApiError> {
        if !self.status.is_client_error() {
            return Err(invalid_cookie_output());
        }
        self.cookies.clear(name)?;
        Ok(self)
    }

    pub(crate) fn code(&self) -> ErrorCode {
        self.code
    }

    pub(crate) fn into_response(self) -> Response {
        let mut response = self.status.into_response();
        if let Some(validation) = &self.validation {
            response.extensions_mut().insert(validation.clone());
        }
        response.extensions_mut().insert(self);
        response
    }
}

impl From<ValidationErrors> for ApiError {
    fn from(validation: ValidationErrors) -> Self {
        Self {
            cookies: CookieChanges::default(),
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: error_code!("validation.failed"),
            validation: Some(validation),
        }
    }
}

/// 服務啟動、重載與關閉錯誤。診斷輸出不展開底層 I/O、設定和執行期原因。
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum ServerError {
    /// 模組契約不合法。
    #[error("模組描述無效")]
    Kernel(#[from] ferrum_kernel::KernelError),
    /// 設定候選無效。
    #[error("設定未通過驗證")]
    Config(#[from] ferrum_config::ConfigError),
    /// 模組解析、準備或回收失敗。
    #[error("執行期操作失敗")]
    Runtime(#[from] ferrum_runtime::RuntimeError),
    /// 無法建立或讀取本機服務所需的資源。
    #[error("本機服務資源無法使用")]
    Io(#[from] std::io::Error),
    /// 靜態路由缺少必要資訊、衝突或超出上限。
    #[error("{0}")]
    InvalidRoute(Box<RouteDiagnostic>),
    /// 模組自訂設定區段未通過結構或語意驗證。
    #[error("{0}")]
    ModuleConfig(Box<ModuleConfigDiagnostic>),
    /// 連接埠或併發容量已變更，不支援熱更新。
    #[error("變更需要重新啟動服務")]
    RestartRequired,
    /// 設定來源在讀取期間不穩定。
    #[error("設定來源不完整或版本尚未穩定")]
    Unstable,
    /// 命令列鍵或值無效。
    #[error("檢查啟動參數或選配能力")]
    Argument,
    /// 必要能力未就緒、設定不合規或檢查逾時。
    #[error("必要能力不可用")]
    Dependency,
    /// 服務狀態不可用。
    #[error("無法確認服務狀態")]
    State,
    /// 在指定關閉期限內無法排空或完成交接。
    #[error("服務關閉期限已到")]
    Shutdown,
}

impl ServerError {
    /// 維護工作無法繼續時記錄固定錯誤碼，並要求服務停止接受新請求。
    ///
    /// ```
    /// use ferrum_http::ServerError;
    /// let error = ServerError::maintenance_failed(&ServerError::State);
    /// assert!(matches!(error, ServerError::Dependency));
    /// ```
    pub fn maintenance_failed(error: &impl FerrumError) -> Self {
        ferrum_observability::event("maintenance.failed", Some(error.metadata().code()));
        Self::Dependency
    }

    /// 以結構化安全診斷建立 [`Self::InvalidRoute`] 錯誤。
    ///
    /// ```
    /// use ferrum_http::{RouteDiagnostic, RouteIssue, ServerError};
    /// let error = ServerError::invalid_route(RouteDiagnostic::new(RouteIssue::InvalidPath));
    /// assert_eq!(error.code().as_str(), "server.invalid_route");
    /// ```
    pub fn invalid_route(diagnostic: RouteDiagnostic) -> Self {
        Self::InvalidRoute(Box::new(diagnostic))
    }

    /// 以結構化安全診斷建立 [`Self::ModuleConfig`] 錯誤。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_kernel::KernelError> {
    /// use ferrum_http::{ModuleConfigDiagnostic, ServerError};
    /// let error = ServerError::module_config(ModuleConfigDiagnostic::invalid_document("demo".parse()?));
    /// assert_eq!(error.code().as_str(), "config.invalid_document");
    /// # Ok(())
    /// # }
    /// ```
    pub fn module_config(diagnostic: ModuleConfigDiagnostic) -> Self {
        Self::ModuleConfig(Box::new(diagnostic))
    }

    /// 取得僅供本機啟動、`--check` 與重載診斷使用的路由違規資訊。
    pub fn route_diagnostic(&self) -> Option<&RouteDiagnostic> {
        match self {
            Self::InvalidRoute(diagnostic) => Some(diagnostic),
            _ => None,
        }
    }

    /// 取得僅供本機啟動、`--check` 與重載診斷使用的模組設定違規資訊。
    pub fn module_config_diagnostic(&self) -> Option<&ModuleConfigDiagnostic> {
        match self {
            Self::ModuleConfig(diagnostic) => Some(diagnostic),
            _ => None,
        }
    }

    /// 取得供本機 `--check` 顯示的安全診斷摘要，不含底層 I/O 原文或秘密。
    pub fn check_summary(&self) -> String {
        match self {
            Self::Runtime(error) => error.to_string(),
            _ => self.to_string(),
        }
    }

    /// 只供內部日誌使用的穩定錯誤碼。
    pub fn code(&self) -> ErrorCode {
        self.metadata().code()
    }
}

impl fmt::Debug for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FerrumError for ServerError {
    fn metadata(&self) -> ErrorMetadata {
        use ErrorCategory::*;
        let (code, category) = match self {
            Self::Kernel(e) => return e.metadata(),
            Self::Config(e) => return e.metadata(),
            Self::Runtime(e) => return e.metadata(),
            Self::Io(_) => (error_code!("server.io"), Unavailable),
            Self::InvalidRoute(_) => (error_code!("server.invalid_route"), Configuration),
            Self::ModuleConfig(diagnostic) => (diagnostic.code(), Configuration),
            Self::RestartRequired => (error_code!("server.restart_required"), Configuration),
            Self::Unstable => (error_code!("server.unstable_source"), Configuration),
            Self::Argument => (error_code!("server.argument"), Validation),
            Self::Dependency => (error_code!("server.dependency"), Unavailable),
            Self::State => (error_code!("server.invalid_state"), Internal),
            Self::Shutdown => (error_code!("server.shutdown_timeout"), Timeout),
        };
        ErrorMetadata::new(code, category, Retry::Never)
    }
}
