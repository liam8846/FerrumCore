use std::collections::{BTreeMap, BTreeSet};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};
use ferrum_http::{
    Application, AuthRequirement, Endpoint, HttpMethod, RouteDiagnostic, RouteIssue, ServerError,
};
use serde::{Serialize, de::DeserializeOwned};
use utoipa::{
    ToSchema,
    openapi::{
        Info, OpenApi, Paths, RefOr,
        path::{HttpMethod as UtoipaMethod, Operation},
        schema::Schema,
    },
};
use utoipa_axum::router::OpenApiRouter;

use crate::operation;

#[cfg(test)]
mod tests;

/// 無法以已登錄的公開傳輸型別建立一致契約。
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ContractError {
    /// 同一操作、路徑或結構名稱的描述互相衝突。
    #[error("契約重複或衝突")]
    Conflict,
    /// 操作未登錄、路徑不同或輸入輸出型別不一致。
    #[error("路由與描述不符")]
    Mismatch,
    /// 存在未解析的參照、非法結構或無法編碼。
    #[error("契約結構無效")]
    Invalid,
    /// 超出操作、結構或編碼預算。
    #[error("契約超過上限")]
    Capacity,
}

impl FerrumError for ContractError {
    fn metadata(&self) -> ErrorMetadata {
        let code = match self {
            Self::Conflict => error_code!("openapi.conflict"),
            Self::Mismatch => error_code!("openapi.mismatch"),
            Self::Invalid => error_code!("openapi.invalid"),
            Self::Capacity => error_code!("openapi.capacity"),
        };
        ErrorMetadata::new(code, ErrorCategory::Configuration, Retry::Never)
    }
}

type Model = (String, RefOr<Schema>);

struct Binding {
    method: HttpMethod,
    path: &'static str,
    auth: AuthRequirement,
    jwt: Option<AuthRequirement>,
    compatible: fn(&Endpoint) -> bool,
    models: Vec<Model>,
    operation: Operation,
}

impl Binding {
    fn matches(&self, endpoint: &Endpoint) -> bool {
        self.method == endpoint.method()
            && self.path == endpoint.path()
            && self.auth == endpoint.auth()
            && self.jwt == endpoint.jwt_requirement()
            && (self.compatible)(endpoint)
    }
}

/// 不執行處理器的靜態契約清單。只會匯出指定快照已啟用的公開業務路徑。
pub struct Catalog {
    title: &'static str,
    version: &'static str,
    bindings: BTreeMap<&'static str, Binding>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self::with_info("FerrumCore 公開 API", env!("CARGO_PKG_VERSION"))
    }
}

impl Catalog {
    /// 為已登錄的公開端點宣告憑證遭拒的 401 回應，不要求呼叫前已登入。
    /// 未登錄、型別或路由不符時回傳 Mismatch。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use ferrum_http::{Endpoint, Reply};
    /// let endpoint = Endpoint::post("demo.verify", "/api/v1/verify", |_, v:String| async move { Ok(Reply::ok(v)) })?.public();
    /// let mut catalog = ferrum_openapi::Catalog::default();
    /// catalog.describe::<String, String>(&endpoint)?;
    /// catalog.describe_unauthorized(&endpoint)?;
    /// # Ok(()) }
    /// ```
    pub fn describe_unauthorized(&mut self, endpoint: &Endpoint) -> Result<(), ContractError> {
        let binding = self
            .bindings
            .get_mut(endpoint.id())
            .ok_or(ContractError::Mismatch)?;
        if binding.auth != AuthRequirement::Public || !binding.matches(endpoint) {
            return Err(ContractError::Mismatch);
        }
        let response =
            serde_json::from_value(operation::problem(401)).map_err(|_| ContractError::Invalid)?;
        binding
            .operation
            .responses
            .responses
            .insert("401".to_owned(), response);
        Ok(())
    }

    /// 以自訂公開 API 標題與版本建立靜態契約清單。
    pub fn with_info(title: &'static str, version: &'static str) -> Self {
        Self {
            title,
            version,
            bindings: BTreeMap::new(),
        }
    }

    /// 從具請求本文的 JSON 端點（`POST`/`PUT`/`PATCH`）及其 Rust 型別建立契約。
    ///
    /// ```
    /// # fn main()->Result<(),Box<dyn std::error::Error>>{
    /// use ferrum_http::{Endpoint, Reply};
    /// let echo=Endpoint::post("demo.echo","/api/v1/echo",|_, input:String| async move { Ok(Reply::ok(input)) })?.public();
    /// let mut catalog=ferrum_openapi::Catalog::default();
    /// catalog.describe::<String,String>(&echo)?;
    /// assert!(catalog.render(&[&echo])?.contains("demo.echo"));
    /// # Ok(())}
    /// ```
    pub fn describe<I, O>(&mut self, endpoint: &Endpoint) -> Result<(), ContractError>
    where
        I: ToSchema + DeserializeOwned + 'static,
        O: ToSchema + Serialize + 'static,
    {
        if !endpoint.has_request_body()
            || !matches!(
                endpoint.method(),
                HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
            )
            || !endpoint.matches::<I, O>()
        {
            return Err(ContractError::Mismatch);
        }
        self.register_binding::<I, O>(endpoint, Some(schema::<I>))
    }

    /// 從無請求本文的 `POST` 命令端點及其輸出型別建立契約。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use ferrum_http::{Endpoint, Reply};
    /// let trigger = Endpoint::post_empty("demo.trigger", "/api/v1/trigger", |_| async {
    ///     Ok(Reply::no_content())
    /// })?
    /// .public();
    /// let mut catalog = ferrum_openapi::Catalog::default();
    /// catalog.describe_post_empty::<()>(&trigger)?;
    /// assert!(catalog.render(&[&trigger])?.contains("demo.trigger"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn describe_post_empty<O>(&mut self, endpoint: &Endpoint) -> Result<(), ContractError>
    where
        O: ToSchema + Serialize + 'static,
    {
        if endpoint.has_request_body()
            || endpoint.method() != HttpMethod::Post
            || !endpoint.matches::<(), O>()
        {
            return Err(ContractError::Mismatch);
        }
        self.register_binding::<(), O>(endpoint, None)
    }

    /// 從無請求本文的公開 `GET` 端點及其輸出型別建立契約。
    pub fn describe_get<O>(&mut self, endpoint: &Endpoint) -> Result<(), ContractError>
    where
        O: ToSchema + Serialize + 'static,
    {
        if endpoint.method() != HttpMethod::Get || !endpoint.matches::<(), O>() {
            return Err(ContractError::Mismatch);
        }
        self.register_binding::<(), O>(endpoint, None)
    }

    /// 從無請求本文的公開 `DELETE` 端點及其輸出型別建立契約。
    pub fn describe_delete<O>(&mut self, endpoint: &Endpoint) -> Result<(), ContractError>
    where
        O: ToSchema + Serialize + 'static,
    {
        if endpoint.method() != HttpMethod::Delete || !endpoint.matches::<(), O>() {
            return Err(ContractError::Mismatch);
        }
        self.register_binding::<(), O>(endpoint, None)
    }

    fn register_binding<I, O>(
        &mut self,
        endpoint: &Endpoint,
        input_schema: Option<fn(&mut Vec<Model>) -> String>,
    ) -> Result<(), ContractError>
    where
        I: 'static,
        O: ToSchema + 'static,
    {
        self.check_insert_slot(endpoint)?;
        let mut models = Vec::new();
        let input = input_schema.map(|build| build(&mut models));
        let output = schema::<O>(&mut models);
        if models.len() > 128 {
            return Err(ContractError::Capacity);
        }
        let operation = operation::build(
            endpoint.id(),
            endpoint.path(),
            input.as_deref(),
            &output,
            endpoint.success_status(),
            endpoint.auth(),
        )?;
        self.bindings.insert(
            endpoint.id(),
            Binding {
                method: endpoint.method(),
                path: endpoint.path(),
                auth: endpoint.auth(),
                jwt: endpoint.jwt_requirement(),
                compatible: Endpoint::matches::<I, O>,
                models,
                operation,
            },
        );
        Ok(())
    }

    fn check_insert_slot(&self, endpoint: &Endpoint) -> Result<(), ContractError> {
        if self.bindings.len() >= 256 {
            return Err(ContractError::Capacity);
        }
        if self.bindings.contains_key(endpoint.id())
            || self.bindings.values().any(|binding| {
                binding.path == endpoint.path() && binding.method == endpoint.method()
            })
        {
            return Err(ContractError::Conflict);
        }
        Ok(())
    }

    /// 將契約驗證加入路由準備流程。發生錯誤時應用拒絕候選快照。
    ///
    /// ```
    /// let app=ferrum_openapi::Catalog::default().attach(ferrum_http::Application::default());
    /// assert!(app.is_ok());
    /// ```
    pub fn attach(self, application: Application) -> Result<Application, ServerError> {
        application.contract(move |routes| {
            self.render(routes).map_err(|_| {
                ServerError::invalid_route(RouteDiagnostic::new(RouteIssue::InvalidContract))
            })
        })
    }

    /// 同時以 Utoipa 與 Axum 驗證操作組合，輸出最多 2 MiB 的 OpenAPI 3.1 JSON。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_openapi::ContractError>{
    /// let json=ferrum_openapi::Catalog::default().render(&[])?;
    /// assert!(!json.contains("/health"));
    /// # Ok(())}
    /// ```
    pub fn render(&self, active: &[&Endpoint]) -> Result<String, ContractError> {
        if active.len() > 256 {
            return Err(ContractError::Capacity);
        }
        let info = Info::new(self.title, self.version);
        let mut router = OpenApiRouter::<()>::with_openapi(OpenApi::new(info, Paths::new()));
        let mut registered = BTreeSet::new();
        let mut models = BTreeMap::new();
        let mut grouped: BTreeMap<&'static str, Vec<(&Binding, &Endpoint)>> = BTreeMap::new();
        let mut has_bearer = false;
        let mut cookies = BTreeSet::new();
        for endpoint in active {
            let entry = self
                .bindings
                .get(endpoint.id())
                .ok_or(ContractError::Mismatch)?;
            if !entry.matches(endpoint) {
                return Err(ContractError::Mismatch);
            }
            if let Some(name) = endpoint
                .cookie_policy()
                .and_then(ferrum_http::CookiePolicy::credential)
            {
                cookies.insert(name);
                has_bearer |= endpoint.accepts_jwt();
            } else if entry.auth != AuthRequirement::Public {
                has_bearer = true;
            }
            if !registered.insert((entry.method, entry.path)) {
                return Err(ContractError::Conflict);
            }
            grouped
                .entry(entry.path)
                .or_default()
                .push((entry, *endpoint));
        }
        let path_count = grouped.len();
        for (_, group) in grouped {
            router = append_path_group(router, group, &mut models)?;
        }
        let document = router.into_openapi();
        operation::encode(document, path_count, active.len(), has_bearer, cookies)
    }
}

fn append_path_group<'a>(
    router: OpenApiRouter<()>,
    group: Vec<(&'a Binding, &Endpoint)>,
    models: &mut BTreeMap<&'a str, &'a RefOr<Schema>>,
) -> Result<OpenApiRouter<()>, ContractError> {
    let mut iter = group.into_iter();
    let Some((first_entry, first_endpoint)) = iter.next() else {
        return Ok(router);
    };
    let mut additions = collect(models, &first_entry.models)?;
    let mut paths = Paths::new();
    paths.add_path_operation(
        first_entry.path,
        vec![utoipa_method(first_entry.method)],
        operation::for_endpoint(&first_entry.operation, first_endpoint)?,
    );
    let mut combined_router = first_endpoint.contract_router();
    for (entry, endpoint) in iter {
        additions.extend(collect(models, &entry.models)?);
        paths.add_path_operation(
            entry.path,
            vec![utoipa_method(entry.method)],
            operation::for_endpoint(&entry.operation, endpoint)?,
        );
        combined_router = combined_router.merge(endpoint.contract_router());
    }
    Ok(router.routes((additions, paths, combined_router)))
}

fn utoipa_method(method: HttpMethod) -> UtoipaMethod {
    match method {
        HttpMethod::Get => UtoipaMethod::Get,
        HttpMethod::Post => UtoipaMethod::Post,
        HttpMethod::Put => UtoipaMethod::Put,
        HttpMethod::Patch => UtoipaMethod::Patch,
        HttpMethod::Delete => UtoipaMethod::Delete,
    }
}

fn schema<T: ToSchema>(models: &mut Vec<Model>) -> String {
    let name = T::name().into_owned();
    models.push((name.clone(), T::schema()));
    T::schemas(models);
    name
}

fn collect<'a>(
    seen: &mut BTreeMap<&'a str, &'a RefOr<Schema>>,
    models: &'a [Model],
) -> Result<Vec<Model>, ContractError> {
    let mut additions = Vec::new();
    for (name, model) in models {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(ContractError::Invalid);
        }
        if let Some(previous) = seen.insert(name, model) {
            if previous != model {
                return Err(ContractError::Conflict);
            }
        } else {
            if seen.len() > 512 {
                return Err(ContractError::Capacity);
            }
            additions.push((name.clone(), model.clone()));
        }
    }
    Ok(additions)
}
