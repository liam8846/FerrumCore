use std::env;
use std::ffi::OsString;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use ferrum_db::PoolBudget;
use secrecy::{ExposeSecret, ExposeSecretMut, SecretBox, SecretString};
use sqlx::ConnectOptions;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use tokio::fs::File;
use tokio::io::AsyncReadExt;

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
        let settings = Self::remote(role, host, port, name, &ca, &password).await?;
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
        if port == 0 {
            return Err(SettingsIssue::InvalidPort.into());
        }
        if !valid_host(&host) {
            return Err(SettingsIssue::InvalidHost.into());
        }
        if !valid_name(&database) {
            return Err(SettingsIssue::InvalidDatabaseName.into());
        }
        let mut pem = Vec::new();
        read_file(ca, 65_536, &mut pem, SettingsIssue::CaFileUnreadable).await?;
        if !pem.starts_with(b"-----BEGIN CERTIFICATE-----") {
            return Err(SettingsIssue::InvalidCaPem.into());
        }
        let mut bytes = SecretBox::new(Box::new(Vec::new()));
        read_file(
            password,
            4096,
            bytes.expose_secret_mut(),
            SettingsIssue::PasswordFileUnreadable,
        )
        .await?;
        let password = parse_secret(bytes.expose_secret())?;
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

    pub(crate) fn options(self) -> Result<PgConnectOptions, PostgresError> {
        if ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGPASSWORD"]
            .iter()
            .any(|key| env::var_os(key).is_some())
        {
            return Err(SettingsIssue::ForbiddenPgEnv.into());
        }
        let operation = self.budget.operation().as_millis().to_string();
        let lock = self.budget.acquire().as_millis().to_string();
        let mut options = PgConnectOptions::new_without_pgpass().host(&self.host);
        if let Ok(ip) = self.host.parse::<IpAddr>() {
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
                ("transaction_timeout", operation.as_str()),
                ("idle_in_transaction_session_timeout", operation.as_str()),
                ("lock_timeout", lock.as_str()),
                ("search_path", "pg_catalog"),
            ])
            .disable_statement_logging())
    }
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

async fn read_file(
    path: &Path,
    limit: u64,
    destination: &mut Vec<u8>,
    issue: SettingsIssue,
) -> Result<(), PostgresError> {
    let meta = tokio::fs::symlink_metadata(path).await.map_err(|_| issue)?;
    if !meta.is_file() || meta.len() > limit || meta.len() == 0 {
        return Err(issue.into());
    }
    let size = usize::try_from(meta.len()).map_err(|_| issue)?;
    let file = File::open(path).await.map_err(|_| issue)?;
    destination.reserve_exact(size);
    let bytes = file
        .take(limit + 1)
        .read_to_end(destination)
        .await
        .map_err(|_| issue)?;
    if u64::try_from(bytes).ok() != Some(meta.len()) {
        return Err(issue.into());
    }
    Ok(())
}
