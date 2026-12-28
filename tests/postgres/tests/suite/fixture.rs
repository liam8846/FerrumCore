use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferrum_db_postgres::{ConnectionSettings, Database, Role};
use ferrum_runtime::{Blocking, read_controlled};
use secrecy::{ExposeSecret, SecretString};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgConnection};
use tokio::time::{Instant, timeout_at};

use super::Result;

#[derive(Clone)]
pub(super) struct Cluster {
    #[cfg(feature = "containers")]
    pub(super) container: String,
    pub(super) directory: PathBuf,
    pub(super) port: u16,
    pub(super) version: i32,
    pub(super) owner: String,
}

pub(super) struct Fixture<'a> {
    pub(super) cluster: &'a Cluster,
    pub(super) name: String,
}

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

pub(super) async fn blocking<T: Send + 'static>(
    end: Instant,
    reason: &'static str,
    task: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let jobs = Blocking::new(1)?;
    let value = jobs
        .run(end.into_std(), move || task().map_err(|_| reason))
        .await?;
    jobs.drain(end.into_std()).await?;
    Ok(value?)
}

impl Cluster {
    #[cfg(feature = "containers")]
    pub(super) async fn wait_for_startup(&self) -> Result {
        if self.container.len() != 64 || !self.container.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("啟動的 PostgreSQL 容器識別碼無效".into());
        }
        let end = Instant::now() + Duration::from_secs(15);
        timeout_at(end, async {
            while self
                .admin_until("postgres", end.min(deadline()))
                .await
                .is_err()
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await?;
        Ok(())
    }

    #[cfg(not(feature = "containers"))]
    pub(super) fn local() -> Result<Self> {
        let cluster = Self {
            directory: PathBuf::from(
                std::env::var_os("FERRUM_TEST_DIRECTORY").ok_or("缺少測試叢集")?,
            ),
            port: std::env::var("FERRUM_TEST_PORT")?.parse()?,
            version: 180007,
            owner: std::env::var("FERRUM_TEST_OWNER")?,
        };
        if !cluster
            .directory
            .file_name()
            .is_some_and(|p| p.to_string_lossy().starts_with("ferrum-sandbox-"))
            || !cluster.owner.starts_with("fixture_")
            || cluster.port == 0
        {
            return Err("只接受專用臨時測試叢集".into());
        }
        Ok(cluster)
    }

    pub(super) fn secret(&self, name: &str, end: Instant) -> Result<SecretString> {
        let password = read_controlled(&self.directory.join(name), 64, end.into_std())?;
        let value = std::str::from_utf8(password.expose_secret())?;
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("測試密碼檔不符規格".into());
        }
        Ok(SecretString::from(value))
    }

    fn options(&self, database: &str, end: Instant) -> Result<PgConnectOptions> {
        let secret = self.secret("fixture.pass", end)?;
        let ca = read_controlled(&self.directory.join("ca.crt"), 65_536, end.into_std())?;
        if ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGPASSWORD"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
        {
            return Err("拒絕外部連線覆寫".into());
        }
        Ok(PgConnectOptions::new_without_pgpass()
            .host("127.0.0.1")
            .hostaddr(std::net::Ipv4Addr::LOCALHOST)
            .port(self.port)
            .database(database)
            .username(&self.owner)
            .password(secret.expose_secret())
            .ssl_mode(PgSslMode::VerifyFull)
            .ssl_root_cert_from_pem(ca.expose_secret().to_vec())
            .disable_statement_logging())
    }

    async fn admin(&self, database: &str) -> Result<PgConnection> {
        self.admin_until(database, deadline()).await
    }

    async fn admin_until(&self, database: &str, end: Instant) -> Result<PgConnection> {
        let cluster = self.clone();
        let name = database.to_owned();
        let options = blocking(end, "測試叢集連線材料無效", move || {
            cluster.options(&name, end)
        })
        .await?;
        timeout_at(end, async {
            let mut connection = PgConnection::connect_with(&options)
                .await
                .map_err(|_| "無法驗證本機測試叢集")?;
            let version: i32 =
                sqlx::query_scalar("SELECT current_setting('server_version_num')::int4")
                    .fetch_one(&mut connection)
                    .await?;
            assert_eq!(version, self.version);
            Ok(connection)
        })
        .await?
    }

    pub(super) async fn run(
        &self,
        case: &str,
        attempt: impl AsyncFnOnce(&Fixture<'_>) -> Result,
    ) -> Result {
        let mut admin = self.admin("postgres").await?;
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let name = format!("ferrum_test_{}_{nonce}", std::process::id());
        let create = format!("CREATE DATABASE {name} OWNER ferrum_migrator");
        let remove = format!("DROP DATABASE {name} WITH (FORCE)");
        timeout_at(
            deadline(),
            sqlx::query(AssertSqlSafe(create)).execute(&mut admin),
        )
        .await??;
        let fixture = Fixture {
            cluster: self,
            name,
        };
        let prepared = timeout_at(deadline(), fixture.restrict())
            .await
            .map_err(Into::into)
            .and_then(|value| value);
        let outcome = match prepared {
            Ok(()) => attempt(&fixture).await,
            Err(error) => Err(error),
        };
        timeout_at(
            deadline(),
            sqlx::query(AssertSqlSafe(remove)).execute(&mut admin),
        )
        .await??;
        outcome?;
        println!(
            "通過 PostgreSQL {}.{} {case}",
            self.version / 10000,
            self.version % 10000
        );
        Ok(())
    }
}

impl Fixture<'_> {
    async fn restrict(&self) -> Result {
        let mut connection = self.cluster.admin(&self.name).await?;
        let revoke = format!("REVOKE ALL ON DATABASE {} FROM PUBLIC", self.name);
        let grant = format!("GRANT CONNECT ON DATABASE {} TO ferrum_service", self.name);
        sqlx::query(AssertSqlSafe(revoke))
            .execute(&mut connection)
            .await?;
        sqlx::query(AssertSqlSafe(grant))
            .execute(&mut connection)
            .await?;
        connection.close().await?;
        Ok(())
    }

    pub(super) async fn admin(&self) -> Result<PgConnection> {
        self.cluster.admin(&self.name).await
    }

    pub(super) async fn settings(&self, role: Role) -> Result<ConnectionSettings> {
        let path = &self.cluster.directory;
        let secret = match role {
            Role::Service => "service.pass",
            Role::Migrator => "migrator.pass",
        };
        Ok(ConnectionSettings::local(
            role,
            self.cluster.port,
            self.name.clone(),
            &path.join("ca.crt"),
            &path.join(secret),
        )
        .await?)
    }

    pub(super) async fn connect(&self, role: Role) -> Result<Database> {
        Ok(Database::connect(self.settings(role).await?).await?)
    }
}
