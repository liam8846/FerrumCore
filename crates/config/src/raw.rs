use std::collections::BTreeMap;

use ferrum_kernel::ModuleId;
use ferrum_validation::parse_timeout;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::net::{IpNet, normalize_host, normalize_origin, parse_bind};
use crate::{ConfigError, Issue, Source};

use crate::settings::SameSite;

const MODULE_KEY_LIMIT: usize = 64;
const MODULE_DEPTH_LIMIT: usize = 4;
const MODULE_BYTES_LIMIT: usize = 16_384;
const HTTP_LIST_LIMIT: usize = 32;

#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Raw {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u8", range(min = 1, max = 1))]
    pub(crate) version: Option<u8>,
    pub(crate) runtime: RuntimeFields,
    pub(crate) http: HttpFields,
    pub(crate) modules: BTreeMap<String, ModuleFields>,
}

#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct RuntimeFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", regex(pattern = "^[1-9][0-9]{0,5}(ms|s)$"))]
    pub(crate) prepare_timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", regex(pattern = "^[1-9][0-9]{0,5}(ms|s)$"))]
    pub(crate) drain_timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", regex(pattern = "^[1-9][0-9]{0,5}(ms|s)$"))]
    pub(crate) request_timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u16", range(min = 1, max = 4096))]
    pub(crate) max_in_flight: Option<u16>,
}

#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct HttpFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u16", range(min = 1, max = 65535))]
    pub(crate) port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) allowed_hosts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) trusted_proxies: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) allowed_origins: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cookies_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cookie_same_site: Option<SameSite>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) allow_credentials: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1024, max = 1_048_576))]
    pub(crate) max_request_bytes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1024, max = 4_194_304))]
    pub(crate) max_response_bytes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 100_000))]
    pub(crate) rate_limit_per_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 100_000))]
    pub(crate) rate_limit_burst: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 100_000))]
    pub(crate) per_ip_rate_per_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 100_000))]
    pub(crate) per_ip_burst: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 1_048_576))]
    pub(crate) per_ip_capacity: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 86_400))]
    pub(crate) per_ip_idle_secs: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 100_000))]
    pub(crate) preflight_rate_per_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "u32", range(min = 1, max = 100_000))]
    pub(crate) preflight_burst: Option<u32>,
}

#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub(crate) struct ModuleFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) enabled: Option<bool>,
    #[serde(flatten)]
    #[schemars(skip)]
    pub(crate) settings: toml::Table,
}

pub(crate) const KEYS: [&str; 23] = [
    "version",
    "runtime.prepare_timeout",
    "runtime.drain_timeout",
    "runtime.request_timeout",
    "runtime.max_in_flight",
    "http.bind",
    "http.port",
    "http.allowed_hosts",
    "http.trusted_proxies",
    "http.allowed_origins",
    "http.cookies_enabled",
    "http.cookie_same_site",
    "http.allow_credentials",
    "http.max_request_bytes",
    "http.max_response_bytes",
    "http.rate_limit_per_sec",
    "http.rate_limit_burst",
    "http.per_ip_rate_per_sec",
    "http.per_ip_burst",
    "http.per_ip_capacity",
    "http.per_ip_idle_secs",
    "http.preflight_rate_per_sec",
    "http.preflight_burst",
];

pub(crate) fn safe_key(path: &str) -> &'static str {
    KEYS.into_iter().find(|&key| key == path).unwrap_or("$")
}

impl Raw {
    pub(crate) fn parse(document: &str) -> Result<Self, ConfigError> {
        let value = toml::from_str::<toml::Table>(document)
            .map_err(|cause| ConfigError::new("$", Issue::InvalidDocument).with(cause))?;
        serde_path_to_error::deserialize(toml::Value::Table(value)).map_err(|cause| {
            ConfigError::new(safe_key(&cause.path().to_string()), Issue::InvalidDocument)
                .with(cause.into_inner())
        })
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = String> + '_ {
        let present = [
            self.version.is_some(),
            self.runtime.prepare_timeout.is_some(),
            self.runtime.drain_timeout.is_some(),
            self.runtime.request_timeout.is_some(),
            self.runtime.max_in_flight.is_some(),
            self.http.bind.is_some(),
            self.http.port.is_some(),
            self.http.allowed_hosts.is_some(),
            self.http.trusted_proxies.is_some(),
            self.http.allowed_origins.is_some(),
            self.http.cookies_enabled.is_some(),
            self.http.cookie_same_site.is_some(),
            self.http.allow_credentials.is_some(),
            self.http.max_request_bytes.is_some(),
            self.http.max_response_bytes.is_some(),
            self.http.rate_limit_per_sec.is_some(),
            self.http.rate_limit_burst.is_some(),
            self.http.per_ip_rate_per_sec.is_some(),
            self.http.per_ip_burst.is_some(),
            self.http.per_ip_capacity.is_some(),
            self.http.per_ip_idle_secs.is_some(),
            self.http.preflight_rate_per_sec.is_some(),
            self.http.preflight_burst.is_some(),
        ];
        KEYS.into_iter()
            .zip(present)
            .filter(|(_, enabled)| *enabled)
            .map(|(key, _)| key.to_owned())
            .chain(self.module_keys())
    }

    fn module_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.modules.iter().flat_map(|(name, fields)| {
            let enabled = fields
                .enabled
                .is_some()
                .then(|| format!("modules.{name}.enabled"));
            let custom = fields
                .settings
                .keys()
                .map(move |subkey| format!("modules.{name}.{subkey}"));
            enabled.into_iter().chain(custom)
        })
    }

    pub(crate) fn validate(&self, source: &Source) -> Result<(), ConfigError> {
        if self.version.is_some_and(|v| v != 1) {
            return Err(ConfigError::new("version", Issue::UnsupportedVersion));
        }
        if self.modules.len() > 128 {
            return Err(ConfigError::new("modules", Issue::Capacity));
        }
        for (name, fields) in &self.modules {
            name.parse::<ModuleId>()
                .map_err(|e| ConfigError::new("modules", Issue::InvalidValue).with(e))?;
            validate_module_settings(&fields.settings)?;
        }
        for key in self.keys() {
            if !source.allows(&key) {
                return Err(ConfigError::new(safe_key(&key), Issue::ForbiddenSource));
            }
        }
        self.validate_limits()
    }

    fn validate_limits(&self) -> Result<(), ConfigError> {
        for (path, value) in [
            ("runtime.prepare_timeout", &self.runtime.prepare_timeout),
            ("runtime.drain_timeout", &self.runtime.drain_timeout),
            ("runtime.request_timeout", &self.runtime.request_timeout),
        ] {
            if let Some(value) = value {
                parse_timeout(path, value)
                    .map_err(|cause| ConfigError::new(path, Issue::InvalidValue).with(cause))?;
            }
        }
        if self
            .runtime
            .max_in_flight
            .is_some_and(|v| !(1..=4096).contains(&v))
        {
            return Err(ConfigError::new(
                "runtime.max_in_flight",
                Issue::InvalidValue,
            ));
        }
        if self.http.port == Some(0) {
            return Err(ConfigError::new("http.port", Issue::InvalidValue));
        }
        self.validate_http()
    }

    fn validate_http(&self) -> Result<(), ConfigError> {
        if let Some(bind) = &self.http.bind {
            parse_bind(bind)?;
        }
        if let Some(hosts) = &self.http.allowed_hosts {
            check_list_bounds("http.allowed_hosts", hosts, 1)?;
            for host in hosts {
                normalize_host("http.allowed_hosts", host)?;
            }
        }
        if let Some(proxies) = &self.http.trusted_proxies {
            check_list_bounds("http.trusted_proxies", proxies, 0)?;
            for proxy in proxies {
                proxy.parse::<IpNet>()?;
            }
        }
        if let Some(origins) = &self.http.allowed_origins {
            check_list_bounds("http.allowed_origins", origins, 0)?;
            for origin in origins {
                normalize_origin(origin)?;
            }
        }
        check_u32_range(
            "http.max_request_bytes",
            self.http.max_request_bytes,
            1_024,
            1_048_576,
        )?;
        check_u32_range(
            "http.max_response_bytes",
            self.http.max_response_bytes,
            1_024,
            4_194_304,
        )?;
        check_u32_range(
            "http.rate_limit_per_sec",
            self.http.rate_limit_per_sec,
            1,
            100_000,
        )?;
        check_u32_range(
            "http.rate_limit_burst",
            self.http.rate_limit_burst,
            1,
            100_000,
        )?;
        check_u32_range(
            "http.per_ip_rate_per_sec",
            self.http.per_ip_rate_per_sec,
            1,
            100_000,
        )?;
        check_u32_range("http.per_ip_burst", self.http.per_ip_burst, 1, 100_000)?;
        check_u32_range(
            "http.per_ip_capacity",
            self.http.per_ip_capacity,
            1,
            1_048_576,
        )?;
        check_u32_range(
            "http.per_ip_idle_secs",
            self.http.per_ip_idle_secs,
            1,
            86_400,
        )?;
        check_u32_range(
            "http.preflight_rate_per_sec",
            self.http.preflight_rate_per_sec,
            1,
            100_000,
        )?;
        check_u32_range(
            "http.preflight_burst",
            self.http.preflight_burst,
            1,
            100_000,
        )?;
        Ok(())
    }
}

fn check_u32_range(
    field: &'static str,
    value: Option<u32>,
    min: u32,
    max: u32,
) -> Result<(), ConfigError> {
    if value.is_some_and(|v| !(min..=max).contains(&v)) {
        return Err(ConfigError::new(field, Issue::InvalidValue));
    }
    Ok(())
}

fn check_list_bounds(
    field: &'static str,
    values: &[String],
    min: usize,
) -> Result<(), ConfigError> {
    if values.len() > HTTP_LIST_LIMIT {
        return Err(ConfigError::new(field, Issue::Capacity));
    }
    if values.len() < min {
        return Err(ConfigError::new(field, Issue::InvalidValue));
    }
    Ok(())
}

fn validate_module_settings(table: &toml::Table) -> Result<(), ConfigError> {
    if table.is_empty() {
        return Ok(());
    }
    let mut keys = 0usize;
    let mut bytes = 0usize;
    inspect_table(table, 1, &mut keys, &mut bytes)?;
    Ok(())
}

fn count_bytes(bytes: &mut usize, add: usize) -> Result<(), ConfigError> {
    *bytes = bytes.saturating_add(add);
    if *bytes > MODULE_BYTES_LIMIT {
        return Err(ConfigError::new("modules", Issue::Capacity));
    }
    Ok(())
}

fn inspect_table(
    table: &toml::Table,
    depth: usize,
    keys: &mut usize,
    bytes: &mut usize,
) -> Result<(), ConfigError> {
    if depth > MODULE_DEPTH_LIMIT {
        return Err(ConfigError::new("modules", Issue::Capacity));
    }
    for (key, value) in table {
        *keys += 1;
        if *keys > MODULE_KEY_LIMIT {
            return Err(ConfigError::new("modules", Issue::Capacity));
        }
        count_bytes(bytes, key.len())?;
        inspect_value(value, depth, keys, bytes)?;
    }
    Ok(())
}

fn inspect_value(
    value: &toml::Value,
    depth: usize,
    keys: &mut usize,
    bytes: &mut usize,
) -> Result<(), ConfigError> {
    match value {
        toml::Value::String(text) => count_bytes(bytes, text.len()),
        toml::Value::Integer(_) | toml::Value::Float(_) | toml::Value::Boolean(_) => {
            count_bytes(bytes, 16)
        }
        toml::Value::Datetime(_) => count_bytes(bytes, 32),
        toml::Value::Table(nested) => inspect_table(nested, depth + 1, keys, bytes),
        toml::Value::Array(items) => {
            if items.len() > MODULE_KEY_LIMIT {
                return Err(ConfigError::new("modules", Issue::Capacity));
            }
            for item in items {
                let next = if matches!(item, toml::Value::Table(_) | toml::Value::Array(_)) {
                    depth + 1
                } else {
                    depth
                };
                if next > MODULE_DEPTH_LIMIT {
                    return Err(ConfigError::new("modules", Issue::Capacity));
                }
                inspect_value(item, next, keys, bytes)?;
            }
            Ok(())
        }
    }
}
