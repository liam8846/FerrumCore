use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU16;
use std::time::Duration;

use ferrum_kernel::ModuleId;
use ferrum_validation::parse_timeout;
use serde::de::DeserializeOwned;

use crate::net::{IpNet, normalize_host, normalize_origin, parse_bind};
use crate::raw::{KEYS, Raw};
use crate::{ConfigError, Issue, Source};

/// 由輸入型別產生 JSON Schema。單位換算、來源權限及跨欄位規則由載入器驗證。
///
/// ```
/// assert!(ferrum_config::schema().contains("request_timeout"));
/// ```
pub fn schema() -> String {
    schemars::schema_for!(Raw).to_value().to_string()
}

/// 模組專屬設定區段的唯讀封裝，支援反序列化為模組強型別設定。
#[derive(Clone, Debug, PartialEq)]
pub struct ModuleConfig(toml::Table);

impl ModuleConfig {
    /// 將模組設定反序列化為強型別結構。
    pub fn deserialize<T: DeserializeOwned>(&self) -> Result<T, ConfigError> {
        let value = toml::Value::Table(self.0.clone());
        T::deserialize(value)
            .map_err(|cause| ConfigError::new("modules", Issue::InvalidDocument).with(cause))
    }

    /// 模組是否未提供任何自訂設定欄位。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// 受管理 Cookie 的跨站傳送政策。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    serde::Deserialize,
    serde::Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum SameSite {
    /// 僅供同站請求使用。
    #[default]
    Strict,
    /// 允許瀏覽器的跨站頂層安全導覽。
    Lax,
    /// 允許跨站傳送，須啟用憑證式 CORS。
    None,
}

/// 已驗證、不可變的有效設定。只將模組所需的局部設定傳給模組。
#[derive(Clone, Debug)]
pub struct Settings {
    prepare_timeout: Duration,
    drain_timeout: Duration,
    request_timeout: Duration,
    max_in_flight: NonZeroU16,
    bind: IpAddr,
    port: NonZeroU16,
    allowed_hosts: Vec<String>,
    trusted_proxies: Vec<IpNet>,
    allowed_origins: Vec<String>,
    cookies_enabled: bool,
    cookie_same_site: SameSite,
    allow_credentials: bool,
    max_request_bytes: usize,
    max_response_bytes: usize,
    rate_limit_per_sec: u32,
    rate_limit_burst: u32,
    per_ip_rate_per_sec: u32,
    per_ip_burst: u32,
    per_ip_capacity: usize,
    per_ip_idle: Duration,
    preflight_rate_per_sec: u32,
    preflight_burst: u32,
    enabled: BTreeSet<ModuleId>,
    module_configs: BTreeMap<ModuleId, toml::Table>,
    origins: BTreeMap<String, Source>,
}

impl PartialEq for Settings {
    fn eq(&self, other: &Self) -> bool {
        self.prepare_timeout == other.prepare_timeout
            && self.drain_timeout == other.drain_timeout
            && self.request_timeout == other.request_timeout
            && self.max_in_flight == other.max_in_flight
            && self.bind == other.bind
            && self.port == other.port
            && self.allowed_hosts == other.allowed_hosts
            && self.trusted_proxies == other.trusted_proxies
            && self.allowed_origins == other.allowed_origins
            && self.cookies_enabled == other.cookies_enabled
            && self.cookie_same_site == other.cookie_same_site
            && self.allow_credentials == other.allow_credentials
            && self.max_request_bytes == other.max_request_bytes
            && self.max_response_bytes == other.max_response_bytes
            && self.rate_limit_per_sec == other.rate_limit_per_sec
            && self.rate_limit_burst == other.rate_limit_burst
            && self.per_ip_rate_per_sec == other.per_ip_rate_per_sec
            && self.per_ip_burst == other.per_ip_burst
            && self.per_ip_capacity == other.per_ip_capacity
            && self.per_ip_idle == other.per_ip_idle
            && self.preflight_rate_per_sec == other.preflight_rate_per_sec
            && self.preflight_burst == other.preflight_burst
            && self.enabled == other.enabled
            && self.module_configs == other.module_configs
    }
}

impl Eq for Settings {}

/// 新舊設定比較結果，不包含原始值。重啟與動態變更同時存在時，整批均須重啟。
#[derive(Debug, Eq, PartialEq)]
pub struct Changes {
    /// 需重啟的鍵。
    pub restart: Vec<&'static str>,
    /// 可透過新快照生效的鍵。
    pub dynamic: Vec<&'static str>,
    /// 需要重新組裝的模組。執行環境再依相依圖擴展影響。
    pub modules: BTreeSet<ModuleId>,
}

impl Settings {
    pub(crate) fn resolve(
        raw: Raw,
        origins: BTreeMap<String, Source>,
    ) -> Result<Self, ConfigError> {
        let timeout = |field, value: Option<String>, fallback| {
            parse_timeout(field, value.as_deref().unwrap_or(fallback))
                .map_err(|e| ConfigError::new(field, Issue::InvalidValue).with(e))
        };
        let number = |field, value| {
            NonZeroU16::new(value).ok_or_else(|| ConfigError::new(field, Issue::InvalidValue))
        };
        let (enabled, module_configs) = resolve_modules(raw.modules)?;
        let runtime = raw.runtime;
        let http = raw.http;
        let bind = resolve_bind(http.bind)?;
        let allowed_hosts = resolve_hosts(http.allowed_hosts)?;
        let trusted_proxies = resolve_proxies(http.trusted_proxies)?;
        let allowed_origins = resolve_origins(http.allowed_origins)?;
        let cookies_enabled = http.cookies_enabled.unwrap_or_default();
        let cookie_same_site = http.cookie_same_site.unwrap_or_default();
        let allow_credentials = http.allow_credentials.unwrap_or_default();
        validate_cookie_settings(
            cookies_enabled,
            cookie_same_site,
            allow_credentials,
            &trusted_proxies,
            &allowed_origins,
        )?;
        let max_request_bytes = http.max_request_bytes.unwrap_or(16_384) as usize;
        let max_response_bytes = http.max_response_bytes.unwrap_or(65_536) as usize;
        let rate_limit_per_sec = http.rate_limit_per_sec.unwrap_or(128);
        let rate_limit_burst = http.rate_limit_burst.unwrap_or(256);
        let per_ip_rate_per_sec = http
            .per_ip_rate_per_sec
            .unwrap_or(rate_limit_per_sec.min(16));
        let per_ip_burst = http.per_ip_burst.unwrap_or(rate_limit_burst.min(32));
        if per_ip_rate_per_sec > rate_limit_per_sec {
            return Err(ConfigError::new(
                "http.per_ip_rate_per_sec",
                Issue::InvalidValue,
            ));
        }
        if per_ip_burst > rate_limit_burst {
            return Err(ConfigError::new("http.per_ip_burst", Issue::InvalidValue));
        }
        Ok(Self {
            prepare_timeout: timeout("runtime.prepare_timeout", runtime.prepare_timeout, "5s")?,
            drain_timeout: timeout("runtime.drain_timeout", runtime.drain_timeout, "10s")?,
            request_timeout: timeout("runtime.request_timeout", runtime.request_timeout, "5s")?,
            max_in_flight: number(
                "runtime.max_in_flight",
                runtime.max_in_flight.unwrap_or(256),
            )?,
            bind,
            port: number("http.port", http.port.unwrap_or(3000))?,
            allowed_hosts,
            trusted_proxies,
            allowed_origins,
            cookies_enabled,
            cookie_same_site,
            allow_credentials,
            max_request_bytes,
            max_response_bytes,
            rate_limit_per_sec,
            rate_limit_burst,
            per_ip_rate_per_sec,
            per_ip_burst,
            per_ip_capacity: http.per_ip_capacity.unwrap_or(16_384) as usize,
            per_ip_idle: Duration::from_secs(u64::from(http.per_ip_idle_secs.unwrap_or(300))),
            preflight_rate_per_sec: http.preflight_rate_per_sec.unwrap_or(64),
            preflight_burst: http.preflight_burst.unwrap_or(128),
            enabled,
            module_configs,
            origins,
        })
    }

    /// 整批模組準備共用的期限長度。
    pub fn prepare_timeout(&self) -> Duration {
        self.prepare_timeout
    }

    /// 舊世代排空及清理共用的期限長度。
    pub fn drain_timeout(&self) -> Duration {
        self.drain_timeout
    }

    /// 單筆請求可使用的最長時間。
    pub fn request_timeout(&self) -> Duration {
        self.request_timeout
    }

    /// 整個服務最多同時接受的請求數。
    pub fn max_in_flight(&self) -> NonZeroU16 {
        self.max_in_flight
    }

    /// HTTP 服務接聽位址。預設為 IPv4 回送位址。
    pub fn bind(&self) -> IpAddr {
        self.bind
    }

    /// 本機 HTTP 服務接聽埠。
    pub fn port(&self) -> NonZeroU16 {
        self.port
    }

    /// 允許的 `Host` 標頭主機名稱清單（已小寫正規化）。
    pub fn allowed_hosts(&self) -> &[String] {
        &self.allowed_hosts
    }

    /// 信任轉發標頭的反向代理 CIDR 清單。
    pub fn trusted_proxies(&self) -> &[IpNet] {
        &self.trusted_proxies
    }

    /// 允許跨來源存取的 `Origin` 白名單（嚴格禁止萬用字元）。
    pub fn allowed_origins(&self) -> &[String] {
        &self.allowed_origins
    }

    /// 是否啟用端點的受管理 Cookie 契約。
    pub fn cookies_enabled(&self) -> bool {
        self.cookies_enabled
    }

    /// 取得統一的 Cookie 跨站傳送政策。
    pub fn cookie_same_site(&self) -> SameSite {
        self.cookie_same_site
    }

    /// 是否授權白名單來源發送跨來源憑證。
    pub fn allow_credentials(&self) -> bool {
        self.allow_credentials
    }

    /// 預設請求本文位元組上限（預設 16 KiB，硬上限 1 MiB）。
    pub fn max_request_bytes(&self) -> usize {
        self.max_request_bytes
    }

    /// 預設 JSON 回應位元組上限（預設 64 KiB，硬上限 4 MiB）。
    pub fn max_response_bytes(&self) -> usize {
        self.max_response_bytes
    }

    /// 全域每秒補充的請求權杖數（預設 128）。
    pub fn rate_limit_per_sec(&self) -> u32 {
        self.rate_limit_per_sec
    }

    /// 全域請求突發容量上限（預設 256）。
    pub fn rate_limit_burst(&self) -> u32 {
        self.rate_limit_burst
    }

    /// 每個來源 IP 每秒補充的權杖數，最多等於全域速率。
    pub fn per_ip_rate_per_sec(&self) -> u32 {
        self.per_ip_rate_per_sec
    }

    /// 每個來源 IP 的突發容量，最多等於全域容量。
    pub fn per_ip_burst(&self) -> u32 {
        self.per_ip_burst
    }

    /// 所有分片合計可追蹤的來源數上限，調整須重啟。
    pub fn per_ip_capacity(&self) -> usize {
        self.per_ip_capacity
    }

    /// 來源桶補滿後可回收所需的最短閒置時間。
    pub fn per_ip_idle(&self) -> Duration {
        self.per_ip_idle
    }

    /// 預檢請求獨立共用桶每秒補充的權杖數。
    pub fn preflight_rate_per_sec(&self) -> u32 {
        self.preflight_rate_per_sec
    }

    /// 預檢請求獨立共用桶的突發容量。
    pub fn preflight_burst(&self) -> u32 {
        self.preflight_burst
    }

    /// 回傳明確啟用的模組。未指定時不啟用任何模組。
    pub fn enabled(&self) -> impl ExactSizeIterator<Item = &ModuleId> {
        self.enabled.iter()
    }

    /// 取得指定模組的原始自訂設定表（若未設定自訂欄位則回傳 `None`）。
    pub fn module_raw(&self, id: &ModuleId) -> Option<&toml::Table> {
        self.module_configs.get(id)
    }

    /// 取得指定模組的設定區段封裝（若未設定自訂欄位則回傳 `None`）。
    pub fn module_section(&self, id: &ModuleId) -> Option<ModuleConfig> {
        self.module_configs.get(id).cloned().map(ModuleConfig)
    }

    /// 反序列化指定模組的強型別自訂設定。未提供自訂欄位時回傳 `Ok(None)`。
    pub fn module_config<T: DeserializeOwned>(
        &self,
        id: &ModuleId,
    ) -> Result<Option<T>, ConfigError> {
        let Some(table) = self.module_configs.get(id) else {
            return Ok(None);
        };
        let value = toml::Value::Table(table.clone());
        let parsed = T::deserialize(value)
            .map_err(|cause| ConfigError::new("modules", Issue::InvalidDocument).with(cause))?;
        Ok(Some(parsed))
    }

    /// 查詢有效欄位來源。未知契約不回傳來源。
    pub fn origin(&self, key: &str) -> Option<&Source> {
        self.origins
            .get(key)
            .or_else(|| KEYS.contains(&key).then_some(&Source::BuiltIn))
    }

    /// 比對有效值，忽略文字差異及來源順序。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_config::ConfigError> {
    /// use ferrum_config::Loader;
    /// let old = Loader::default().load()?;
    /// let next = Loader::default().port(9000)?.load()?;
    /// assert_eq!(old.changes(&next).restart, ["http.port"]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn changes(&self, next: &Self) -> Changes {
        let restart = diff_restart(self, next);
        let dynamic = diff_dynamic(self, next);
        let modules = diff_modules(self, next);
        Changes {
            restart,
            dynamic,
            modules,
        }
    }
}

fn validate_cookie_settings(
    enabled: bool,
    same_site: SameSite,
    credentials: bool,
    proxies: &[IpNet],
    origins: &[String],
) -> Result<(), ConfigError> {
    if enabled && (proxies.is_empty() || proxies.iter().any(IpNet::matches_every_address)) {
        return Err(ConfigError::new(
            "http.trusted_proxies",
            Issue::InvalidValue,
        ));
    }
    if credentials
        && (!enabled
            || origins.is_empty()
            || origins.iter().any(|origin| !origin.starts_with("https://")))
    {
        return Err(ConfigError::new(
            "http.allow_credentials",
            Issue::InvalidValue,
        ));
    }
    if same_site == SameSite::None && !credentials {
        return Err(ConfigError::new(
            "http.cookie_same_site",
            Issue::InvalidValue,
        ));
    }
    Ok(())
}

fn diff_restart(old: &Settings, next: &Settings) -> Vec<&'static str> {
    let mut restart = Vec::new();
    if diff_modules(old, next)
        .iter()
        .any(|id| id.as_str() == "auth")
    {
        restart.push("modules.auth");
    }
    if old.bind != next.bind {
        restart.push("http.bind");
    }
    if old.port != next.port {
        restart.push("http.port");
    }
    if old.max_in_flight != next.max_in_flight {
        restart.push("runtime.max_in_flight");
    }
    if old.cookies_enabled != next.cookies_enabled {
        restart.push("http.cookies_enabled");
    }
    if old.cookie_same_site != next.cookie_same_site {
        restart.push("http.cookie_same_site");
    }
    if old.per_ip_capacity != next.per_ip_capacity {
        restart.push("http.per_ip_capacity");
    }
    restart
}

fn diff_dynamic(old: &Settings, next: &Settings) -> Vec<&'static str> {
    let mut dynamic = Vec::new();
    if old.prepare_timeout != next.prepare_timeout {
        dynamic.push("runtime.prepare_timeout");
    }
    if old.drain_timeout != next.drain_timeout {
        dynamic.push("runtime.drain_timeout");
    }
    if old.request_timeout != next.request_timeout {
        dynamic.push("runtime.request_timeout");
    }
    if old.allowed_hosts != next.allowed_hosts {
        dynamic.push("http.allowed_hosts");
    }
    if old.trusted_proxies != next.trusted_proxies {
        dynamic.push("http.trusted_proxies");
    }
    if old.allowed_origins != next.allowed_origins {
        dynamic.push("http.allowed_origins");
    }
    if old.max_request_bytes != next.max_request_bytes {
        dynamic.push("http.max_request_bytes");
    }
    if old.max_response_bytes != next.max_response_bytes {
        dynamic.push("http.max_response_bytes");
    }
    if old.rate_limit_per_sec != next.rate_limit_per_sec {
        dynamic.push("http.rate_limit_per_sec");
    }
    if old.rate_limit_burst != next.rate_limit_burst {
        dynamic.push("http.rate_limit_burst");
    }
    if old.allow_credentials != next.allow_credentials {
        dynamic.push("http.allow_credentials");
    }
    if old.per_ip_rate_per_sec != next.per_ip_rate_per_sec {
        dynamic.push("http.per_ip_rate_per_sec");
    }
    if old.per_ip_burst != next.per_ip_burst {
        dynamic.push("http.per_ip_burst");
    }

    if old.per_ip_idle != next.per_ip_idle {
        dynamic.push("http.per_ip_idle_secs");
    }
    if old.preflight_rate_per_sec != next.preflight_rate_per_sec {
        dynamic.push("http.preflight_rate_per_sec");
    }
    if old.preflight_burst != next.preflight_burst {
        dynamic.push("http.preflight_burst");
    }
    dynamic
}

fn diff_modules(old: &Settings, next: &Settings) -> BTreeSet<ModuleId> {
    let mut modules: BTreeSet<_> = old
        .enabled
        .symmetric_difference(&next.enabled)
        .cloned()
        .collect();
    for id in old.module_configs.keys().chain(next.module_configs.keys()) {
        if old.module_configs.get(id) != next.module_configs.get(id) {
            modules.insert(id.clone());
        }
    }
    modules
}

type ModuleResolution = (BTreeSet<ModuleId>, BTreeMap<ModuleId, toml::Table>);

fn resolve_modules(
    modules: BTreeMap<String, crate::raw::ModuleFields>,
) -> Result<ModuleResolution, ConfigError> {
    let mut enabled = BTreeSet::new();
    let mut configs = BTreeMap::new();
    for (raw_id, fields) in modules {
        let id = raw_id
            .parse::<ModuleId>()
            .map_err(|e| ConfigError::new("modules", Issue::InvalidValue).with(e))?;
        if fields.enabled.unwrap_or(false) {
            enabled.insert(id.clone());
        }
        if !fields.settings.is_empty() {
            configs.insert(id, fields.settings);
        }
    }
    Ok((enabled, configs))
}

fn resolve_bind(bind: Option<String>) -> Result<IpAddr, ConfigError> {
    match bind {
        Some(value) => parse_bind(&value),
        None => Ok(IpAddr::V4(Ipv4Addr::LOCALHOST)),
    }
}

fn resolve_hosts(hosts: Option<Vec<String>>) -> Result<Vec<String>, ConfigError> {
    match hosts {
        Some(list) => list
            .into_iter()
            .map(|host| normalize_host("http.allowed_hosts", &host))
            .collect(),
        None => Ok(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]),
    }
}

fn resolve_proxies(proxies: Option<Vec<String>>) -> Result<Vec<IpNet>, ConfigError> {
    match proxies {
        Some(list) => list.into_iter().map(|entry| entry.parse()).collect(),
        None => Ok(Vec::new()),
    }
}

fn resolve_origins(origins: Option<Vec<String>>) -> Result<Vec<String>, ConfigError> {
    match origins {
        Some(list) => list
            .into_iter()
            .map(|origin| normalize_origin(&origin))
            .collect(),
        None => Ok(Vec::new()),
    }
}
