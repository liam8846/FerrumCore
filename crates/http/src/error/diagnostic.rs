use std::fmt;

use ferrum_error::{ErrorCode, error_code};
use ferrum_kernel::ModuleId;
use ferrum_validation::ValidationErrors;

/// 啟動、組裝或熱重載期間的靜態路由與元件違規類別。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RouteIssue {
    /// 端點操作識別碼不符合命名規則。
    InvalidEndpointId,
    /// 端點路徑模板不符合版本、字元或參數限制。
    InvalidPath,
    /// 端點建構器不支援指定的 HTTP 方法。
    InvalidMethod,
    /// 權限範圍名稱不符合命名或長度規則。
    InvalidScope,
    /// 請求或回應位元組上限不在允許範圍內。
    InvalidSizeLimit,
    /// Cookie 政策設定無效、重複或在唯讀方法上要求寫入。
    InvalidCookiePolicy,
    /// JWT 認證宣告不符合安全限制或與端點方法／Cookie 政策衝突。
    InvalidJwtPolicy,
    /// 問題類型 URN 前綴格式不合法。
    InvalidProblemNamespace,
    /// 重複安裝單例應用元件（驗證器、觀測器或契約）。
    DuplicateComponent,
    /// 應用程式已達組態回呼或維護工作登錄上限。
    ComponentCapacityExceeded,
    /// 組態回呼內禁止再次登錄新的組態回呼。
    NestedConfigure,
    /// 應用程式已達 256 條路由上限。
    RouteCapacityExceeded,
    /// 端點識別碼前綴與所屬模組識別碼不一致。
    ModulePrefixMismatch,
    /// 不同或相同模組重複登錄同一個端點識別碼。
    DuplicateEndpointId,
    /// 重複登錄相同的 HTTP 方法與路徑組合。
    DuplicateRoutePath,
    /// 存在受保護端點但尚未安裝請求標頭驗證器。
    MissingAuthenticator,
    /// 宣告 Cookie 憑證驗證的端點缺少驗證器或為公開端點。
    MissingCookieAuthenticator,
    /// 端點宣告 Cookie 政策但設定檔未啟用 `http.cookies_enabled`。
    CookiesDisabled,
    /// 端點宣告接受 JWT 但設定檔未啟用 `jwt` 模組。
    JwtModuleDisabled,
    /// 設定檔有效回應位元組上限低於端點宣告之最低需求。
    ResponseBudgetExceeded,
    /// OpenAPI 或其他路由契約文件產生失敗、為空或超過大小上限。
    InvalidContract,
}

impl RouteIssue {
    /// 取得對應的繁體中文簡潔違規說明。
    pub fn description(self) -> &'static str {
        match self {
            Self::InvalidEndpointId => "端點識別碼格式無效",
            Self::InvalidPath => "路徑模板格式無效",
            Self::InvalidMethod => "不支援此 HTTP 方法",
            Self::InvalidScope => "權限範圍格式無效",
            Self::InvalidSizeLimit => "請求或回應大小限制超出允許範圍",
            Self::InvalidCookiePolicy => "Cookie 政策無效或與方法／JWT 設定衝突",
            Self::InvalidJwtPolicy => "JWT 宣告不符合端點安全限制",
            Self::InvalidProblemNamespace => "問題類型 URN 前綴格式無效",
            Self::DuplicateComponent => "重複安裝單例元件",
            Self::ComponentCapacityExceeded => "已達元件登錄上限",
            Self::NestedConfigure => "禁止於組態回呼內再次登錄組態器",
            Self::RouteCapacityExceeded => "已達 256 條路由登錄上限",
            Self::ModulePrefixMismatch => "端點識別碼前綴與所屬模組不一致",
            Self::DuplicateEndpointId => "重複登錄端點識別碼",
            Self::DuplicateRoutePath => "重複登錄相同的 HTTP 方法與路徑",
            Self::MissingAuthenticator => "受保護端點缺少請求標頭驗證器",
            Self::MissingCookieAuthenticator => "Cookie 憑證端點須非公開且安裝 Cookie 驗證器",
            Self::CookiesDisabled => "端點使用 Cookie 但未啟用 http.cookies_enabled",
            Self::JwtModuleDisabled => "端點接受 JWT 但未啟用 modules.jwt.enabled",
            Self::ResponseBudgetExceeded => "有效回應上限低於端點最低需求",
            Self::InvalidContract => "路由契約產生失敗或內容不合規",
        }
    }
}

/// 僅限本機啟動、重載與 `--check` 使用的結構化路由違規診斷。
/// 所有欄位均限受控型別與靜態識別，不得承載秘密或未受信任輸入原文。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteDiagnostic {
    issue: RouteIssue,
    module: Option<ModuleId>,
    endpoint: Option<&'static str>,
    path: Option<&'static str>,
    field: Option<&'static str>,
}

impl RouteDiagnostic {
    /// 建立指定違規類別的路由診斷資訊。
    ///
    /// ```
    /// use ferrum_http::{RouteDiagnostic, RouteIssue};
    /// let diag = RouteDiagnostic::new(RouteIssue::InvalidPath).with_path("/bad");
    /// assert_eq!(diag.issue(), RouteIssue::InvalidPath);
    /// assert_eq!(diag.path(), Some("/bad"));
    /// ```
    pub fn new(issue: RouteIssue) -> Self {
        Self {
            issue,
            module: None,
            endpoint: None,
            path: None,
            field: None,
        }
    }

    /// 附加已驗證的所屬模組識別碼。
    pub fn with_module(mut self, module: ModuleId) -> Self {
        self.module = Some(module);
        self
    }

    /// 附加靜態端點操作識別碼。
    pub fn with_endpoint(mut self, endpoint: &'static str) -> Self {
        self.endpoint = Some(endpoint);
        self
    }

    /// 附加靜態路徑模板。
    pub fn with_path(mut self, path: &'static str) -> Self {
        self.path = Some(path);
        self
    }

    /// 附加靜態設定或元件欄位名稱。
    pub fn with_field(mut self, field: &'static str) -> Self {
        self.field = Some(field);
        self
    }

    /// 取得違規類別。
    pub fn issue(&self) -> RouteIssue {
        self.issue
    }

    /// 取得相關模組識別碼。
    pub fn module(&self) -> Option<&ModuleId> {
        self.module.as_ref()
    }

    /// 取得相關靜態端點識別碼。
    pub fn endpoint(&self) -> Option<&'static str> {
        self.endpoint
    }

    /// 取得相關靜態路徑模板。
    pub fn path(&self) -> Option<&'static str> {
        self.path
    }

    /// 取得相關靜態欄位或元件名稱。
    pub fn field(&self) -> Option<&'static str> {
        self.field
    }
}

impl fmt::Display for RouteDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(module) = &self.module {
            write!(f, "模組 {module} ")?;
        }
        if let Some(endpoint) = self.endpoint {
            write!(f, "端點 {endpoint} ")?;
        }
        if let Some(path) = self.path {
            write!(f, "路徑 {path} ")?;
        }
        if let Some(field) = self.field {
            write!(f, "欄位 {field} ")?;
        }
        f.write_str(self.issue.description())
    }
}

/// 模組自訂設定區段在啟動、重載與 `--check` 時的違規類別。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ModuleConfigIssue {
    /// 設定區段結構、未知欄位或資料型別無效。
    InvalidDocument,
    /// 設定欄位的值未通過模組語意驗證規則。
    InvalidValue,
}

/// 僅限本機啟動、重載與 `--check` 使用的模組設定診斷資訊。
/// 僅保存模組識別、靜態欄位名稱與穩定規則碼，絕不包含原始設定值。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleConfigDiagnostic {
    module: ModuleId,
    issue: ModuleConfigIssue,
    field: Option<&'static str>,
    rule: Option<ErrorCode>,
}

impl ModuleConfigDiagnostic {
    /// 建立模組設定結構、未知欄位或型別無效之診斷。
    pub fn invalid_document(module: ModuleId) -> Self {
        Self {
            module,
            issue: ModuleConfigIssue::InvalidDocument,
            field: None,
            rule: None,
        }
    }

    /// 建立模組設定欄位語意驗證失敗之診斷。
    pub fn invalid_value(
        module: ModuleId,
        field: Option<&'static str>,
        rule: Option<ErrorCode>,
    ) -> Self {
        Self {
            module,
            issue: ModuleConfigIssue::InvalidValue,
            field,
            rule,
        }
    }

    /// 從領域 [`ValidationErrors`] 擷取首筆安全欄位名稱與規則碼，丟棄任何輸入原文。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_kernel::KernelError> {
    /// use ferrum_error::error_code;
    /// use ferrum_http::{ModuleConfigDiagnostic, ModuleConfigIssue};
    /// use ferrum_validation::ValidationErrors;
    /// let module = "example".parse()?;
    /// let errors = ValidationErrors::new("greeting_prefix", error_code!("example.invalid_prefix"));
    /// let diag = ModuleConfigDiagnostic::from_validation(module, &errors);
    /// assert_eq!(diag.issue(), ModuleConfigIssue::InvalidValue);
    /// assert_eq!(diag.field(), Some("greeting_prefix"));
    /// assert_eq!(diag.rule().map(|c| c.as_str()), Some("example.invalid_prefix"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn from_validation(module: ModuleId, errors: &ValidationErrors) -> Self {
        let first = errors.fields().first();
        Self::invalid_value(
            module,
            first.map(|item| item.path()),
            first.map(|item| item.code()),
        )
    }

    /// 取得所屬模組識別碼。
    pub fn module(&self) -> &ModuleId {
        &self.module
    }

    /// 取得設定違規類別。
    pub fn issue(&self) -> ModuleConfigIssue {
        self.issue
    }

    /// 取得違規的靜態欄位名稱。
    pub fn field(&self) -> Option<&'static str> {
        self.field
    }

    /// 取得觸發失敗的穩定規則錯誤碼。
    pub fn rule(&self) -> Option<ErrorCode> {
        self.rule
    }

    /// 取得對應的穩定錯誤碼。
    pub fn code(&self) -> ErrorCode {
        match self.issue {
            ModuleConfigIssue::InvalidDocument => error_code!("config.invalid_document"),
            ModuleConfigIssue::InvalidValue => error_code!("config.invalid_value"),
        }
    }
}

impl fmt::Display for ModuleConfigDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "模組 {}", self.module)?;
        match self.issue {
            ModuleConfigIssue::InvalidDocument => f.write_str(" 的設定結構、未知欄位或型別無效"),
            ModuleConfigIssue::InvalidValue => {
                if let Some(field) = self.field {
                    write!(f, " 的設定欄位 {field} 未通過驗證")?;
                } else {
                    f.write_str(" 的設定值未通過驗證")?;
                }
                if let Some(rule) = self.rule {
                    write!(f, "（規則 {rule}）")?;
                }
                Ok(())
            }
        }
    }
}
