use std::env;
use std::ffi::OsString;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use ferrum_db::PoolBudget;
use secrecy::{ExposeSecret, SecretSlice, SecretString};
use sqlx::ConnectOptions;
use sqlx::postgres::{PgConnectOptions, PgSslMode};

use crate::{PostgresError, SettingsIssue};

#[cfg(test)]
mod tests;

/// 本機與標準服務分離服務與遷移角色，絕不從資料庫網址推導使用者。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    /// 僅具有必要執行期權限。
    Service,
    /// 僅限獨立的結構遷移工作。
    Migrator,
}

impl Role {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Service => "ferrum_service",
            Self::Migrator => "ferrum_migrator",
        }
    }

    fn password_variable(self) -> &'static str {
        match self {
            Self::Service => "FERRUM_DB_SERVICE_PASSWORD_FILE",
            Self::Migrator => "FERRUM_DB_MIGRATOR_PASSWORD_FILE",
        }
    }

    fn default_budget_parts(self) -> (u16, u16, u64, u64) {
        match self {
            Self::Service => (4, 8, 2_000, 5_000),
            Self::Migrator => (1, 0, 2_000, 30_000),
        }
    }

    fn budget(self) -> Result<PoolBudget, PostgresError> {
        let (connections, waiters, acquire_ms, operation_ms) = self.default_budget_parts();
        Ok(PoolBudget::new(
            connections,
            waiters,
            Duration::from_millis(acquire_ms),
            Duration::from_millis(operation_ms),
        )?)
    }
}

/// 支援驗證憑證之本機或遠端主庫連線設定。刻意不提供可輸出連線資訊的格式化實作。
pub struct ConnectionSettings {
    pub(crate) role: Role,
    pub(crate) budget: PoolBudget,
    pub(crate) instances: u32,
    host: String,
    port: u16,
    database: String,
    pub(crate) statement_cache: usize,
    ca: Vec<u8>,
    password: SecretString,
}

impl ConnectionSettings {
    /// 使用 `FERRUM_DB_PORT`、`FERRUM_DB_NAME`、`FERRUM_DB_CA_FILE` 及角色專屬的密碼檔。
    /// 服務與遷移分別讀取 `FERRUM_DB_SERVICE_PASSWORD_FILE` 及 `FERRUM_DB_MIGRATOR_PASSWORD_FILE`。
    /// 未設定 `FERRUM_DB_HOST` 時預設使用 `127.0.0.1`。
    /// 建立連線時，DNS 主機名與 `PGHOSTADDR` 並存會拒絕連線，明確 IP 則固定使用指定的位址。
    /// 可選配 `FERRUM_DB_MAX_CONNECTIONS`、`FERRUM_DB_MAX_WAITERS`、`FERRUM_DB_ACQUIRE_TIMEOUT_MS`、
    /// `FERRUM_DB_OPERATION_TIMEOUT_MS`、`FERRUM_DB_INSTANCES` 與 `FERRUM_DB_STATEMENT_CACHE`。
    ///
    /// ```no_run
    /// # async fn example()->Result<(),ferrum_db_postgres::PostgresError>{
    /// use ferrum_db_postgres::{ConnectionSettings,Role};
    /// let settings = ConnectionSettings::from_env(Role::Service).await?;
    /// # Ok(())}
    /// ```
    pub async fn from_env(role: Role) -> Result<Self, PostgresError> {
        Self::from_env_until(role, Instant::now() + role.budget()?.operation()).await
    }

    pub(crate) async fn from_env_until(role: Role, end: Instant) -> Result<Self, PostgresError> {
        let host = match env::var_os("FERRUM_DB_HOST") {
            Some(raw) => raw.into_string().map_err(|_| SettingsIssue::InvalidHost)?,
            None => "127.0.0.1".to_owned(),
        };
        let port = env::var("FERRUM_DB_PORT")
            .map_err(|_| SettingsIssue::MissingEnv)?
            .parse()
            .map_err(|_| SettingsIssue::InvalidPort)?;
        let name = env::var("FERRUM_DB_NAME").map_err(|_| SettingsIssue::MissingEnv)?;
        let ca = PathBuf::from(env::var_os("FERRUM_DB_CA_FILE").ok_or(SettingsIssue::MissingEnv)?);
        let password =
            PathBuf::from(env::var_os(role.password_variable()).ok_or(SettingsIssue::MissingEnv)?);
        let settings = Self::remote_until(role, host, port, name, &ca, &password, end).await?;
        settings.apply_env_overrides(&|key| env::var_os(key))
    }

    pub(crate) fn apply_env_overrides(
        mut self,
        lookup: &impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, PostgresError> {
        let (def_conn, def_wait, def_acq_ms, def_op_ms) = self.role.default_budget_parts();
        let max_connections = parse_optional(
            lookup,
            "FERRUM_DB_MAX_CONNECTIONS",
            SettingsIssue::InvalidBudget,
        )?
        .unwrap_or(def_conn);
        let max_waiters = parse_optional(
            lookup,
            "FERRUM_DB_MAX_WAITERS",
            SettingsIssue::InvalidBudget,
        )?
        .unwrap_or(def_wait);
        let acquire_ms = parse_optional(
            lookup,
            "FERRUM_DB_ACQUIRE_TIMEOUT_MS",
            SettingsIssue::InvalidBudget,
        )?
        .unwrap_or(def_acq_ms);
        let operation_ms = parse_optional(
            lookup,
            "FERRUM_DB_OPERATION_TIMEOUT_MS",
            SettingsIssue::InvalidBudget,
        )?
        .unwrap_or(def_op_ms);
        let budget = PoolBudget::new(
            max_connections,
            max_waiters,
            Duration::from_millis(acquire_ms),
            Duration::from_millis(operation_ms),
        )
        .map_err(|_| SettingsIssue::InvalidBudget)?;
        self = self.with_budget(budget);
        if let Some(instances) = parse_optional(
            lookup,
            "FERRUM_DB_INSTANCES",
            SettingsIssue::InvalidInstances,
        )? {
            self = self.with_instances(instances)?;
        }
        if let Some(cache) = parse_optional(
            lookup,
            "FERRUM_DB_STATEMENT_CACHE",
            SettingsIssue::InvalidBudget,
        )? {
            if cache > 512 {
                return Err(SettingsIssue::InvalidBudget.into());
            }
            self = self.with_statement_cache(cache);
        }
        Ok(self)
    }

    /// 從受控的本機檔案建立 `127.0.0.1` 連線設定，不接受符號連結、空白密碼、多行秘密或無界輸入。
    ///
    /// ```
    /// # async fn check(){
    /// use ferrum_db_postgres::{ConnectionSettings,Role};
    /// use std::path::Path;
    /// let file = Path::new("invalid");
    /// assert!(ConnectionSettings::local(Role::Service,0,"test".into(),file,file).await.is_err());
    /// # }
    /// ```
    pub async fn local(
        role: Role,
        port: u16,
        database: String,
        ca: &Path,
        password: &Path,
    ) -> Result<Self, PostgresError> {
        Self::remote(role, "127.0.0.1".to_owned(), port, database, ca, password).await
    }

    /// 建立具完整憑證驗證與密碼檔保護的遠端或內網主庫連線設定。
    pub async fn remote(
        role: Role,
        host: String,
        port: u16,
        database: String,
        ca: &Path,
        password: &Path,
    ) -> Result<Self, PostgresError> {
        let end = Instant::now() + role.budget()?.operation();
        Self::remote_until(role, host, port, database, ca, password, end).await
    }

    async fn remote_until(
        role: Role,
        host: String,
        port: u16,
        database: String,
        ca: &Path,
        password: &Path,
        end: Instant,
    ) -> Result<Self, PostgresError> {
        if port == 0 {
            return Err(SettingsIssue::InvalidPort.into());
        }
        if !valid_host(&host) {
            return Err(SettingsIssue::InvalidHost.into());
        }
        if !valid_name(&database) {
            return Err(SettingsIssue::InvalidDatabaseName.into());
        }
        let jobs = ferrum_runtime::Blocking::new(1).map_err(|_| PostgresError::Settings)?;
        let (ca, password) = (ca.to_owned(), password.to_owned());
        let material = jobs
            .run(end, move || read_credentials(&ca, &password, end))
            .await
            .map_err(|_| ferrum_db::Failure::Timeout)?;
        jobs.drain(end)
            .await
            .map_err(|_| ferrum_db::Failure::Timeout)?;
        let (pem, password) = material?;
        Ok(Self {
            role,
            host,
            port,
            database,
            statement_cache: 64,
            instances: 1,
            ca: pem,
            password,
            budget: role.budget()?,
        })
    }

    /// 改用經過驗證的單池預算，仍需核對實際節點容量。
    pub fn with_budget(mut self, budget: PoolBudget) -> Self {
        self.budget = budget;
        self
    }

    /// 設定每條連線的預編譯陳述式快取容量（上限 512，預設 64）。
    pub fn with_statement_cache(mut self, capacity: usize) -> Self {
        self.statement_cache = capacity.min(512);
        self
    }

    /// 設定共享同一資料庫節點的應用副本數量（1 至 1024），用於核算總連線容量預算。
    pub fn with_instances(mut self, instances: u16) -> Result<Self, PostgresError> {
        if !(1..=1024).contains(&instances) {
            return Err(SettingsIssue::InvalidInstances.into());
        }
        self.instances = u32::from(instances);
        Ok(self)
    }

    pub(crate) async fn options_until(
        self,
        end: Instant,
    ) -> Result<PgConnectOptions, PostgresError> {
        let jobs = ferrum_runtime::Blocking::new(1).map_err(|_| PostgresError::Settings)?;
        let options = jobs
            .run(end, move || self.options())
            .await
            .map_err(|_| ferrum_db::Failure::Timeout)?;
        jobs.drain(end)
            .await
            .map_err(|_| ferrum_db::Failure::Timeout)?;
        options
    }

    fn options(self) -> Result<PgConnectOptions, PostgresError> {
        let address = checked_address(&self.host, |key| env::var_os(key).is_some())?;
        let operation = self.budget.operation().as_millis().to_string();
        let lock = self.budget.acquire().as_millis().to_string();
        let mut options = PgConnectOptions::new_without_pgpass().host(&self.host);
        if let Some(ip) = address {
            options = options.hostaddr(ip);
        }
        Ok(options
            .port(self.port)
            .username(self.role.name())
            .database(&self.database)
            .password(self.password.expose_secret())
            .application_name(self.role.name())
            .ssl_mode(PgSslMode::VerifyFull)
            .ssl_root_cert_from_pem(self.ca)
            .statement_cache_capacity(self.statement_cache)
            .options([
                ("statement_timeout", operation.as_str()),
                ("idle_in_transaction_session_timeout", operation.as_str()),
                ("lock_timeout", lock.as_str()),
                ("search_path", "pg_catalog"),
            ])
            .disable_statement_logging())
    }
}

fn checked_address(
    host: &str,
    present: impl Fn(&str) -> bool,
) -> Result<Option<IpAddr>, PostgresError> {
    let address = host.parse::<IpAddr>().ok();
    if (address.is_none() && present("PGHOSTADDR"))
        || ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGPASSWORD"]
            .into_iter()
            .any(present)
    {
        return Err(SettingsIssue::ForbiddenPgEnv.into());
    }
    Ok(address)
}

fn parse_optional<T: FromStr>(
    lookup: &impl Fn(&str) -> Option<OsString>,
    key: &str,
    issue: SettingsIssue,
) -> Result<Option<T>, PostgresError> {
    let Some(raw) = lookup(key) else {
        return Ok(None);
    };
    let text = raw.into_string().map_err(|_| issue)?;
    text.parse::<T>().map(Some).map_err(|_| issue.into())
}

fn valid_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
        || host.contains(['/', '?', '#', '@', '\\', '*'])
    {
        return false;
    }
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    !host.contains(':')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 63
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn parse_secret(bytes: &[u8]) -> Result<SecretString, PostgresError> {
    let raw = std::str::from_utf8(bytes).map_err(|_| SettingsIssue::InvalidPasswordFile)?;
    let line = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    if line.trim().is_empty() || line.chars().any(char::is_control) {
        return Err(SettingsIssue::InvalidPasswordFile.into());
    }
    Ok(SecretString::from(line))
}

fn read_credentials(
    ca: &Path,
    password: &Path,
    end: Instant,
) -> Result<(Vec<u8>, SecretString), PostgresError> {
    let pem = read_file(ca, 65_536, end, SettingsIssue::CaFileUnreadable)?;
    if !pem
        .expose_secret()
        .starts_with(b"-----BEGIN CERTIFICATE-----")
    {
        return Err(SettingsIssue::InvalidCaPem.into());
    }
    let bytes = read_file(password, 4096, end, SettingsIssue::PasswordFileUnreadable)?;
    Ok((
        pem.expose_secret().to_vec(),
        parse_secret(bytes.expose_secret())?,
    ))
}

fn read_file(
    path: &Path,
    limit: usize,
    end: Instant,
    issue: SettingsIssue,
) -> Result<SecretSlice<u8>, PostgresError> {
    ferrum_runtime::read_controlled(path, limit, end).map_err(|_| issue.into())
}
