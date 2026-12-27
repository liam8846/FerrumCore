use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use ferrum_kernel::ModuleId;

use crate::raw::{Raw, safe_key};
use crate::{ConfigError, Issue, Settings};

#[cfg(test)]
mod tests;

const MAX_BYTES: usize = 65_536;
const ENV_VALUE_LIMIT: usize = 256;

/// 由低至高的設定優先序。來源權限在合併前逐欄檢查。
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[non_exhaustive]
pub enum Source {
    /// 程式內建的安全預設值，不接受外部指定。
    BuiltIn,
    /// 應用基礎設定，可宣告設定格式版本。
    DefaultFile,
    /// 只能覆寫指定模組的設定。
    Module(ModuleId),
    /// 應用選定的環境設定檔。
    Profile,
    /// 限明確進入開發模式的本機設定。
    Local,
    /// 已由應用驗證的遠端來源，只能調整請求期限。
    Remote,
    /// 符合前綴的環境變數。
    Environment,
    /// 只接受服務連接埠的命令列覆寫。
    CommandLine,
}

impl Source {
    pub(crate) fn allows(&self, key: &str) -> bool {
        match self {
            Self::BuiltIn => false,
            Self::DefaultFile => true,
            Self::Module(id) => {
                key == format!("modules.{id}.enabled") || key.starts_with(&format!("modules.{id}."))
            }
            Self::Remote => key == "runtime.request_timeout",
            Self::CommandLine => key == "http.port",
            Self::Local | Self::Profile | Self::Environment => key != "version",
        }
    }
}

/// 每個來源只接受一份完整輸入。失敗會消耗候選，防止呼叫端誤套用部分結果。
#[derive(Default)]
pub struct Loader {
    layers: BTreeMap<Source, Raw>,
    development: bool,
}

impl Loader {
    /// 明確允許開發環境的本機覆寫。
    ///
    /// ```
    /// use ferrum_config::{Loader, Source};
    /// assert!(Loader::development().toml(Source::Local, "").is_ok());
    /// ```
    pub fn development() -> Self {
        Self {
            development: true,
            ..Self::default()
        }
    }

    /// 加入一份 TOML 文件，上限 64 KiB。拒絕未知欄位、非法覆寫或同級衝突。
    ///
    /// ```
    /// use ferrum_config::{Loader, Source};
    /// assert!(Loader::default().toml(Source::Profile, "unexpected = 1").is_err());
    /// ```
    pub fn toml(self, source: Source, document: &str) -> Result<Self, ConfigError> {
        if document.len() > MAX_BYTES {
            return Err(ConfigError::new("$", Issue::Capacity));
        }
        if matches!(
            source,
            Source::Environment | Source::CommandLine | Source::BuiltIn
        ) {
            return Err(ConfigError::new("$", Issue::ForbiddenSource));
        }
        self.insert(source, Raw::parse(document)?)
    }

    /// 最多讀取上限加一個位元組。讀取錯誤與空文件分開處理。
    ///
    /// ```
    /// use ferrum_config::{Loader, Source};
    /// assert!(Loader::default().read(Source::DefaultFile, &b"version = 1"[..]).is_ok());
    /// ```
    pub fn read(self, source: Source, input: impl Read) -> Result<Self, ConfigError> {
        let mut document = String::new();
        input
            .take(MAX_BYTES as u64 + 1)
            .read_to_string(&mut document)
            .map_err(|e| ConfigError::new("$", Issue::Unreadable).with(e))?;
        self.toml(source, &document)
    }

    /// 套用核准前綴的環境覆寫。預設前綴為 FERRUM，僅接受大寫鍵、雙底線階層、
    /// 十進位正整數、帶單位的期限和小寫 true 或 false。其他前綴忽略。
    ///
    /// ```
    /// use ferrum_config::Loader;
    /// # fn main() -> Result<(), ferrum_config::ConfigError> {
    /// let settings = Loader::default().environment("FERRUM", [("FERRUM__HTTP__PORT", "9000")])?.load()?;
    /// assert_eq!(settings.port().get(), 9000);
    /// # Ok(())
    /// # }
    /// ```
    pub fn environment<'a>(
        self,
        prefix: &str,
        entries: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, ConfigError> {
        if prefix.is_empty() || prefix.len() > 32 || !prefix.bytes().all(|c| c.is_ascii_uppercase())
        {
            return Err(ConfigError::new("$", Issue::InvalidValue));
        }
        let prefix = format!("{prefix}__");
        let mut raw = Raw::default();
        let mut keys = BTreeSet::new();
        for (key, value) in entries {
            if !key
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(&prefix))
            {
                continue;
            }
            if key.len() > 160 || value.len() > ENV_VALUE_LIMIT || keys.len() >= 133 {
                return Err(ConfigError::new("$", Issue::Capacity));
            }
            if value.chars().any(char::is_control) {
                return Err(ConfigError::new("$", Issue::InvalidValue));
            }
            if !keys.insert(key) {
                return Err(ConfigError::new("$", Issue::DuplicateSource));
            }
            let path = environment_path(key, &prefix)?;
            set_environment(&mut raw, &path, value)?;
        }
        self.insert(Source::Environment, raw)
    }

    /// 以命令列覆寫接聽埠。零值或二次指定會拒絕整份候選。
    ///
    /// ```
    /// assert!(ferrum_config::Loader::default().port(0).is_err());
    /// ```
    pub fn port(self, port: u16) -> Result<Self, ConfigError> {
        let mut raw = Raw::default();
        raw.http.port = Some(port);
        self.insert(Source::CommandLine, raw)
    }

    fn insert(mut self, source: Source, raw: Raw) -> Result<Self, ConfigError> {
        if source == Source::Local && !self.development {
            return Err(ConfigError::new("$", Issue::ForbiddenSource));
        }
        if self.layers.contains_key(&source) {
            return Err(ConfigError::new("$", Issue::DuplicateSource));
        }
        if self.layers.len() >= 135 {
            return Err(ConfigError::new("$", Issue::Capacity));
        }
        raw.validate(&source)?;
        self.layers.insert(source, raw);
        Ok(self)
    }

    /// 依來源排序、合併並再次驗證。回傳的快照才可用於組裝服務。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_config::ConfigError> {
    /// let settings = ferrum_config::Loader::default().load()?;
    /// assert_eq!(settings.enabled().count(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn load(self) -> Result<Settings, ConfigError> {
        let mut builder = config::Config::builder();
        let mut origins = BTreeMap::new();
        for (source, layer) in self.layers {
            for key in layer.keys() {
                origins.insert(key, source.clone());
            }
            let config = config::Config::try_from(&layer).map_err(invalid_layer)?;
            builder = builder.add_source(config);
        }
        let config = builder.build().map_err(invalid_layer)?;
        let raw: Raw = serde_path_to_error::deserialize(config).map_err(|cause| {
            ConfigError::new(safe_key(&cause.path().to_string()), Issue::InvalidDocument)
                .with(cause.into_inner())
        })?;
        raw.validate(&Source::DefaultFile)?;
        Settings::resolve(raw, origins)
    }
}

fn invalid_layer(cause: config::ConfigError) -> ConfigError {
    ConfigError::new("$", Issue::InvalidDocument).with(cause)
}

fn environment_path(key: &str, prefix: &str) -> Result<String, ConfigError> {
    let key = key
        .strip_prefix(prefix)
        .ok_or_else(|| ConfigError::new("$", Issue::InvalidDocument))?;
    if !key
        .bytes()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    {
        return Err(ConfigError::new("$", Issue::InvalidDocument));
    }
    Ok(key.replace("__", ".").to_ascii_lowercase())
}

fn parse_env_uint<T: std::str::FromStr>(key: &str, value: &str) -> Result<T, ConfigError> {
    let invalid = || ConfigError::new(safe_key(key), Issue::InvalidValue);
    if value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    value.parse::<T>().map_err(|_| invalid())
}

fn set_environment(raw: &mut Raw, key: &str, value: &str) -> Result<(), ConfigError> {
    let invalid = || ConfigError::new(safe_key(key), Issue::InvalidValue);
    match key {
        "runtime.prepare_timeout" => raw.runtime.prepare_timeout = Some(value.to_owned()),
        "runtime.drain_timeout" => raw.runtime.drain_timeout = Some(value.to_owned()),
        "runtime.request_timeout" => raw.runtime.request_timeout = Some(value.to_owned()),
        "runtime.max_in_flight" => raw.runtime.max_in_flight = Some(parse_env_uint(key, value)?),
        "http.bind" => raw.http.bind = Some(value.to_owned()),
        "http.port" => raw.http.port = Some(parse_env_uint(key, value)?),
        "http.allowed_hosts" => raw.http.allowed_hosts = Some(parse_env_list(key, value)?),
        "http.trusted_proxies" => raw.http.trusted_proxies = Some(parse_env_list(key, value)?),
        "http.allowed_origins" => raw.http.allowed_origins = Some(parse_env_list(key, value)?),
        "http.cookies_enabled" => {
            raw.http.cookies_enabled = Some(value.parse().map_err(|_| invalid())?)
        }
        "http.allow_credentials" => {
            raw.http.allow_credentials = Some(value.parse().map_err(|_| invalid())?)
        }
        "http.cookie_same_site" => {
            raw.http.cookie_same_site = Some(match value {
                "strict" => crate::SameSite::Strict,
                "lax" => crate::SameSite::Lax,
                "none" => crate::SameSite::None,
                _ => return Err(invalid()),
            })
        }
        "http.max_request_bytes" => raw.http.max_request_bytes = Some(parse_env_uint(key, value)?),
        "http.max_response_bytes" => {
            raw.http.max_response_bytes = Some(parse_env_uint(key, value)?)
        }
        "http.rate_limit_per_sec" => {
            raw.http.rate_limit_per_sec = Some(parse_env_uint(key, value)?)
        }
        "http.rate_limit_burst" => raw.http.rate_limit_burst = Some(parse_env_uint(key, value)?),
        "http.per_ip_rate_per_sec" => {
            raw.http.per_ip_rate_per_sec = Some(parse_env_uint(key, value)?)
        }
        "http.per_ip_burst" => raw.http.per_ip_burst = Some(parse_env_uint(key, value)?),
        "http.per_ip_capacity" => raw.http.per_ip_capacity = Some(parse_env_uint(key, value)?),
        "http.per_ip_idle_secs" => raw.http.per_ip_idle_secs = Some(parse_env_uint(key, value)?),
        "http.preflight_rate_per_sec" => {
            raw.http.preflight_rate_per_sec = Some(parse_env_uint(key, value)?)
        }
        "http.preflight_burst" => raw.http.preflight_burst = Some(parse_env_uint(key, value)?),
        _ => set_module_environment(raw, key, value)?,
    }
    Ok(())
}

fn parse_env_list(key: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for entry in value.split(',') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::new(safe_key(key), Issue::InvalidValue));
        }
        items.push(trimmed.to_owned());
    }
    Ok(items)
}

fn set_module_environment(raw: &mut Raw, key: &str, value: &str) -> Result<(), ConfigError> {
    let rest = key
        .strip_prefix("modules.")
        .ok_or_else(|| ConfigError::new("$", Issue::InvalidDocument))?;
    let (name, field) = rest
        .split_once('.')
        .ok_or_else(|| ConfigError::new("$", Issue::InvalidDocument))?;
    if field == "enabled" {
        let enabled = value
            .parse::<bool>()
            .map_err(|_| ConfigError::new("$", Issue::InvalidValue))?;
        raw.modules.entry(name.to_owned()).or_default().enabled = Some(enabled);
        return Ok(());
    }
    if field.is_empty()
        || field.contains('.')
        || !field
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(ConfigError::new("$", Issue::InvalidDocument));
    }
    raw.modules
        .entry(name.to_owned())
        .or_default()
        .settings
        .insert(field.to_owned(), toml::Value::String(value.to_owned()));
    Ok(())
}
