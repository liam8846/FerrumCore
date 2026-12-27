use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use ferrum_config::{ModuleConfig, Settings};
use ferrum_health::{Health, Snapshot};
use ferrum_kernel::{ModuleDescriptor, ModuleId};
use ferrum_runtime::Registry;

use crate::CookieAuthenticator;
use crate::admission::route::{RouteName, RoutePolicy, fallback};
use crate::auth::{AuthRequirement, Authenticator};
use crate::endpoint::{Endpoint, HttpMethod};
use crate::integration::{Contract, Monitor, Observer};
use crate::{RouteDiagnostic, RouteIssue, ServerError};

#[cfg(test)]
pub(crate) use crate::endpoint::{BODY_LIMIT, encode, valid_path};

#[cfg(test)]
mod tests;

const NEVER_READY: u64 = 0;
const ALWAYS_READY: u64 = u64::MAX;

pub(crate) struct SharedHealth {
    inner: RwLock<Health>,
    epoch: Instant,
    ready_until_nanos: AtomicU64,
}

impl Default for SharedHealth {
    fn default() -> Self {
        Self {
            inner: RwLock::new(Health::default()),
            epoch: Instant::now(),
            ready_until_nanos: AtomicU64::new(NEVER_READY),
        }
    }
}

impl SharedHealth {
    pub(crate) fn with_write<R>(
        &self,
        op: impl FnOnce(&mut Health) -> R,
    ) -> Result<R, ServerError> {
        let mut health = self.inner.write().map_err(|_| ServerError::State)?;
        let out = op(&mut health);
        let next = match health.ready_until(Instant::now()) {
            None => NEVER_READY,
            Some(None) => ALWAYS_READY,
            Some(Some(until)) => until
                .checked_duration_since(self.epoch)
                .and_then(|d| u64::try_from(d.as_nanos()).ok())
                .map_or(NEVER_READY, |nanos| nanos.min(ALWAYS_READY - 1)),
        };
        self.ready_until_nanos.store(next, Ordering::Release);
        Ok(out)
    }

    pub(crate) fn is_ready(&self) -> bool {
        let cached = self.ready_until_nanos.load(Ordering::Acquire);
        if cached == ALWAYS_READY {
            return true;
        }
        if cached == NEVER_READY {
            return false;
        }
        let now = Instant::now();
        if let Some(elapsed) = now.checked_duration_since(self.epoch) {
            return u64::try_from(elapsed.as_nanos()).is_ok_and(|nanos| nanos < cached);
        }
        self.snapshot(now).is_some_and(Snapshot::ready)
    }

    pub(crate) fn snapshot(&self, now: Instant) -> Option<Snapshot> {
        self.inner.read().ok().map(|health| health.snapshot(now))
    }
}

pub(crate) type HealthState = Arc<SharedHealth>;
pub(crate) type ConfigValidator =
    Arc<dyn Fn(Option<&ModuleConfig>) -> Result<(), ServerError> + Send + Sync>;

/// 封裝模組描述、端點與選配設定驗證器的組裝單位，支援設定熱重載前驗證。
pub struct ModuleBundle {
    descriptor: ModuleDescriptor,
    endpoints: Vec<Endpoint>,
    validator: Option<ConfigValidator>,
}

impl ModuleBundle {
    /// 建立模組組裝單位，預設不附帶自訂設定驗證器。
    pub fn new(
        descriptor: ModuleDescriptor,
        endpoints: impl IntoIterator<Item = Endpoint>,
    ) -> Self {
        Self {
            descriptor,
            endpoints: endpoints.into_iter().collect(),
            validator: None,
        }
    }

    /// 掛載在啟動與熱重載前執行的模組設定驗證器。驗證失敗將拒絕整批設定切換。
    pub fn with_config_validator<F>(mut self, validator: F) -> Self
    where
        F: Fn(Option<&ModuleConfig>) -> Result<(), ServerError> + Send + Sync + 'static,
    {
        self.validator = Some(Arc::new(validator));
        self
    }

    pub(crate) fn into_parts(self) -> (ModuleDescriptor, Vec<Endpoint>, Option<ConfigValidator>) {
        (self.descriptor, self.endpoints, self.validator)
    }
}

/// 本機與反向代理服務的組裝清單。未登錄任何業務模組時只提供三個最低限度的公開探針。
pub struct Application {
    #[cfg(feature = "http2")]
    pub(crate) http2: bool,
    #[cfg(feature = "redis")]
    pub(crate) redis: Option<Arc<ferrum_redis::Redis>>,
    #[cfg(feature = "redis")]
    pub(crate) redis_registered: bool,
    pub(crate) configurers: Vec<crate::integration::Configure>,
    pub(crate) maintenance: Vec<crate::integration::Maintenance>,
    pub(crate) registry: Registry,
    pub(crate) endpoints: BTreeMap<ModuleId, Vec<Endpoint>>,
    pub(crate) validators: BTreeMap<ModuleId, ConfigValidator>,
    ids: BTreeSet<&'static str>,
    paths: BTreeSet<(HttpMethod, &'static str)>,
    pub(crate) namespace: &'static str,
    pub(crate) health: HealthState,
    pub(crate) rate_stats: Arc<crate::RateLimitStats>,
    pub(crate) observer: Option<Observer>,
    pub(crate) monitors: Vec<Arc<Monitor>>,
    pub(crate) contract: Option<Contract>,
    pub(crate) authenticators: Authenticators,
    pub(crate) metrics: Option<crate::integration::MetricsEndpoint>,
}

impl Default for Application {
    fn default() -> Self {
        Self {
            #[cfg(feature = "http2")]
            http2: false,
            #[cfg(feature = "redis")]
            redis: None,
            #[cfg(feature = "redis")]
            redis_registered: false,
            configurers: Vec::new(),
            maintenance: Vec::new(),
            registry: Registry::default(),
            endpoints: BTreeMap::new(),
            validators: BTreeMap::new(),
            ids: BTreeSet::new(),
            paths: BTreeSet::new(),
            namespace: "urn:ferrum:problem:",
            health: HealthState::default(),
            observer: None,
            rate_stats: Arc::default(),
            monitors: Vec::new(),
            contract: None,
            authenticators: Authenticators::default(),
            metrics: None,
        }
    }
}

impl Application {
    /// 指定固定的問題類型 URN 前綴。只接受非空的小寫識別、連字號與冒號。
    ///
    /// ```
    /// assert!(ferrum_http::Application::default().problem_namespace("urn:demo:problem:").is_ok());
    /// ```
    pub fn problem_namespace(mut self, prefix: &'static str) -> Result<Self, ServerError> {
        if prefix.len() > 128
            || !prefix.starts_with("urn:")
            || !prefix.ends_with(':')
            || prefix.len() <= 5
            || prefix.contains("::")
            || !prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'-'))
        {
            return Err(ServerError::invalid_route(RouteDiagnostic::new(
                RouteIssue::InvalidProblemNamespace,
            )));
        }
        self.namespace = prefix;
        Ok(self)
    }

    /// 註冊受管理 Cookie 的驗證器。每個應用只允許一個。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Application, ClientInfo, CookieValue, Principal};
    /// let app = Application::default().cookie_authenticator(|_value: CookieValue, _client: ClientInfo| async {
    ///     Principal::new("example-user", [])
    /// })?;
    /// assert_eq!(app.module_count(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn cookie_authenticator(
        mut self,
        auth: impl CookieAuthenticator,
    ) -> Result<Self, ServerError> {
        if self.authenticators.cookie.is_some() {
            return Err(ServerError::invalid_route(
                RouteDiagnostic::new(RouteIssue::DuplicateComponent)
                    .with_field("cookie_authenticator"),
            ));
        }
        self.authenticators.cookie = Some(Arc::new(auth));
        Ok(self)
    }

    /// 安裝請求身分驗證器。禁止重複安裝；凡登錄受保護端點時皆必須具備此元件。
    pub fn authenticator(mut self, auth: impl Authenticator) -> Result<Self, ServerError> {
        if self.authenticators.headers.is_some() {
            return Err(ServerError::invalid_route(
                RouteDiagnostic::new(RouteIssue::DuplicateComponent).with_field("authenticator"),
            ));
        }
        self.authenticators.headers = Some(Arc::new(auth));
        Ok(self)
    }

    /// 登錄靜態描述與公開路由。未啟用的模組只接受衝突檢查，不掛載路由。
    /// 所有模組共用 256 個路由名額，重複識別或同方法同路徑會拒絕整份組裝。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Application, Endpoint, Reply};
    /// use ferrum_kernel::{ModuleDescriptor, Version};
    /// let module = ModuleDescriptor::new("demo".parse()?, "範例", Version::new(1,0,0), "示範")?;
    /// let echo = Endpoint::post("demo.echo", "/api/v1/echo", |_, value:u8| async move { Ok(Reply::ok(value)) })?.public();
    /// let app = Application::default().register(module, [echo])?;
    /// assert_eq!(app.module_count(),1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn register(
        self,
        module: ModuleDescriptor,
        endpoints: impl IntoIterator<Item = Endpoint>,
    ) -> Result<Self, ServerError> {
        self.register_module(ModuleBundle::new(module, endpoints))
    }

    /// 登錄完整的模組組裝單位（含選配設定驗證器）。
    pub fn register_module(mut self, bundle: ModuleBundle) -> Result<Self, ServerError> {
        let (module, endpoints, validator) = bundle.into_parts();
        let owner = module.id().clone();
        self.registry.register(module)?;
        if let Some(validator) = validator {
            self.validators.insert(owner.clone(), validator);
        }
        let routes = self.endpoints.entry(owner.clone()).or_default();
        for route in endpoints {
            let issue = if self.paths.len() >= 256 {
                Some(RouteIssue::RouteCapacityExceeded)
            } else if !route
                .id()
                .split_once('.')
                .is_some_and(|(prefix, _)| prefix == owner.as_str())
            {
                Some(RouteIssue::ModulePrefixMismatch)
            } else if !self.ids.insert(route.id()) {
                Some(RouteIssue::DuplicateEndpointId)
            } else if !self.paths.insert((route.method(), route.path())) {
                Some(RouteIssue::DuplicateRoutePath)
            } else {
                None
            };
            if let Some(issue) = issue {
                return Err(endpoint_error(issue, &owner, &route));
            }
            routes.push(route);
        }
        Ok(self)
    }

    /// 已編入並登錄的模組數，不代表目前啟用數量。
    pub fn module_count(&self) -> usize {
        self.endpoints.len()
    }
}

#[derive(Clone, Default)]
pub(crate) struct Authenticators {
    #[cfg(feature = "jwt")]
    pub(crate) jwt: Option<Arc<crate::jwt::Access>>,
    pub(crate) headers: Option<Arc<dyn Authenticator>>,
    pub(crate) cookie: Option<Arc<dyn CookieAuthenticator>>,
}

pub(crate) struct Routes {
    pub(crate) settings: Settings,
    pub(crate) router: Router,
    pub(crate) contract: Option<String>,
    pub(crate) health: HealthState,
}

impl PartialEq for Routes {
    fn eq(&self, other: &Self) -> bool {
        self.settings == other.settings && self.contract == other.contract
    }
}

impl Routes {
    pub(crate) fn build(
        settings: Settings,
        health: &HealthState,
        endpoints: &BTreeMap<ModuleId, Vec<Endpoint>>,
        validators: &BTreeMap<ModuleId, ConfigValidator>,
        contract: Option<&Contract>,
        authenticators: &Authenticators,
    ) -> Result<Self, ServerError> {
        check_auth_coverage(endpoints, authenticators.headers.is_some())?;
        validate_enabled_modules(&settings, validators)?;
        let active: Vec<_> = settings
            .enabled()
            .filter_map(|id| {
                endpoints
                    .get(id)
                    .map(|list| list.iter().map(move |ep| (id.clone(), ep)))
            })
            .flatten()
            .collect();
        check_endpoint_coverage(endpoints, &settings, authenticators)?;
        let active_refs: Vec<_> = active.iter().map(|(_, ep)| *ep).collect();
        let document = contract.map(|render| render(&active_refs)).transpose()?;
        if document
            .as_ref()
            .is_some_and(|doc| doc.is_empty() || doc.len() > 2 * 1024 * 1024)
        {
            return Err(ServerError::invalid_route(RouteDiagnostic::new(
                RouteIssue::InvalidContract,
            )));
        }
        let router = mount_active_routes(
            health_routes(health, &settings),
            &active,
            &settings,
            authenticators,
        );
        let limit = settings.max_request_bytes();
        let router = router
            .fallback(move |request| fallback(request, limit, StatusCode::NOT_FOUND))
            .method_not_allowed_fallback(move |request| {
                fallback(request, limit, StatusCode::METHOD_NOT_ALLOWED)
            });
        Ok(Self {
            settings,
            router,
            contract: document,
            health: Arc::clone(health),
        })
    }
}

fn endpoint_error(issue: RouteIssue, module: &ModuleId, endpoint: &Endpoint) -> ServerError {
    ServerError::invalid_route(
        RouteDiagnostic::new(issue)
            .with_module(module.clone())
            .with_endpoint(endpoint.id())
            .with_path(endpoint.path()),
    )
}

fn endpoint_field_error(
    issue: RouteIssue,
    module: &ModuleId,
    endpoint: &Endpoint,
    field: &'static str,
) -> ServerError {
    ServerError::invalid_route(
        RouteDiagnostic::new(issue)
            .with_module(module.clone())
            .with_endpoint(endpoint.id())
            .with_path(endpoint.path())
            .with_field(field),
    )
}

pub(crate) fn check_auth_coverage(
    endpoints: &BTreeMap<ModuleId, Vec<Endpoint>>,
    has_authenticator: bool,
) -> Result<(), ServerError> {
    if has_authenticator {
        return Ok(());
    }
    for (module, list) in endpoints {
        if let Some(ep) = list.iter().find(|ep| {
            ep.auth() != AuthRequirement::Public
                && !ep.accepts_jwt()
                && ep
                    .cookie_policy()
                    .and_then(crate::CookiePolicy::credential)
                    .is_none()
        }) {
            return Err(endpoint_error(RouteIssue::MissingAuthenticator, module, ep));
        }
    }
    Ok(())
}

pub(crate) fn check_endpoint_coverage(
    endpoints: &BTreeMap<ModuleId, Vec<Endpoint>>,
    settings: &Settings,
    authenticators: &Authenticators,
) -> Result<(), ServerError> {
    #[cfg(feature = "jwt")]
    if crate::jwt::registered(endpoints)
        && settings.enabled().any(|id| id.as_str() == "jwt")
        && !ferrum_config::IpNet::restricted_proxies(settings.trusted_proxies())
    {
        return Err(ServerError::Argument);
    }
    for id in settings.enabled() {
        let Some(list) = endpoints.get(id) else {
            continue;
        };
        for endpoint in list {
            check_single_endpoint(id, endpoint, settings, authenticators)?;
        }
    }
    Ok(())
}

fn check_single_endpoint(
    module: &ModuleId,
    endpoint: &Endpoint,
    settings: &Settings,
    authenticators: &Authenticators,
) -> Result<(), ServerError> {
    if endpoint
        .max_response_bytes()
        .unwrap_or(settings.max_response_bytes())
        < endpoint.min_response_bytes
    {
        return Err(endpoint_field_error(
            RouteIssue::ResponseBudgetExceeded,
            module,
            endpoint,
            "http.max_response_bytes",
        ));
    }
    if endpoint.accepts_jwt() && !settings.enabled().any(|id| id.as_str() == "jwt") {
        return Err(endpoint_field_error(
            RouteIssue::JwtModuleDisabled,
            module,
            endpoint,
            "modules.jwt.enabled",
        ));
    }
    if let Some(policy) = endpoint.cookie_policy() {
        if !settings.cookies_enabled() {
            return Err(endpoint_field_error(
                RouteIssue::CookiesDisabled,
                module,
                endpoint,
                "http.cookies_enabled",
            ));
        }
        if policy.credential().is_some()
            && (endpoint.auth() == AuthRequirement::Public || authenticators.cookie.is_none())
        {
            return Err(endpoint_error(
                RouteIssue::MissingCookieAuthenticator,
                module,
                endpoint,
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_enabled_modules(
    settings: &Settings,
    validators: &BTreeMap<ModuleId, ConfigValidator>,
) -> Result<(), ServerError> {
    for id in settings.enabled() {
        if let Some(validate) = validators.get(id) {
            validate(settings.module_section(id).as_ref())?;
        }
    }
    Ok(())
}

fn collect_module_configs(settings: &Settings) -> BTreeMap<ModuleId, Arc<ModuleConfig>> {
    settings
        .enabled()
        .filter_map(|id| {
            settings
                .module_section(id)
                .map(|section| (id.clone(), Arc::new(section)))
        })
        .collect()
}

fn mount_active_routes(
    mut router: Router,
    active: &[(ModuleId, &Endpoint)],
    settings: &Settings,
    authenticators: &Authenticators,
) -> Router {
    let module_configs = collect_module_configs(settings);
    let default_req = settings.max_request_bytes();
    let default_resp = settings.max_response_bytes();
    let mut grouped: BTreeMap<&'static str, MethodRouter> = BTreeMap::new();
    for (module_id, endpoint) in active {
        let req_limit = endpoint.max_request_bytes().unwrap_or(default_req);
        let resp_limit = endpoint.max_response_bytes().unwrap_or(default_resp);
        let policy = RoutePolicy {
            name: endpoint.id(),
            #[cfg(feature = "jwt")]
            jwt: endpoint.jwt_requirement(),
            #[cfg(feature = "jwt")]
            session_route: crate::SessionRoute::allows(
                endpoint.method(),
                endpoint.id(),
                endpoint.path(),
            ),
            auth: endpoint.auth(),
            cookies: endpoint.cookie_policy().cloned().map(Arc::new),
            same_site: settings.cookie_same_site(),
            request_limit: req_limit,
            response_limit: resp_limit,
            module_config: module_configs.get(module_id).cloned(),
        };
        let bound = policy.bind(endpoint.contract_router(), authenticators.clone());
        let method_router = grouped
            .remove(endpoint.path())
            .map_or(bound.clone(), |existing| existing.merge(bound));
        grouped.insert(endpoint.path(), method_router);
    }
    for (path, method_router) in grouped {
        router = router.route(path, method_router);
    }
    router
}

fn health_routes(health: &HealthState, settings: &Settings) -> Router {
    let mut router = Router::new();
    let limit = settings.max_request_bytes();
    for (path, name) in [
        ("/health/startup", "health.startup"),
        ("/health/live", "health.live"),
        ("/health/ready", "health.ready"),
    ] {
        let state = Arc::clone(health);
        let handler = get(
            move |request: axum::http::Request<axum::body::Body>| async move {
                let mut response = if request
                    .headers()
                    .get(axum::http::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .is_some_and(|size| size > limit as u64)
                {
                    StatusCode::PAYLOAD_TOO_LARGE.into_response()
                } else {
                    probe(&state, name)
                };
                response.extensions_mut().insert(RouteName(name));
                response
            },
        );
        router = router.route(path, handler);
    }
    router
}

fn probe(health: &HealthState, name: &str) -> Response {
    let Some(snapshot) = health.snapshot(Instant::now()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let passed = match name {
        "health.live" => snapshot.live(),
        "health.startup" => snapshot.started(),
        "health.ready" => snapshot.ready(),
        _ => false,
    };
    if passed {
        StatusCode::OK.into_response()
    } else {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}
