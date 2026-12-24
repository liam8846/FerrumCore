use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferrum_db_postgres::{ConnectionSettings, Database, Role};
use secrecy::{ExposeSecret, SecretString};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgConnection};
use tokio::time::{Instant, timeout};

use super::Result;

pub(super) struct Cluster {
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

impl Cluster {
    #[cfg(feature = "containers")]
    pub(super) async fn wait_for_startup(&self) -> Result {
        timeout(Duration::from_secs(15), async {
            while self.admin("postgres").await.is_err() {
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

    pub(super) fn secret(&self, name: &str) -> Result<SecretString> {
        let password = SecretString::from(fs::read_to_string(self.directory.join(name))?);
        let value = password.expose_secret();
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("測試密碼檔不符規格".into());
        }
        Ok(password)
    }

    async fn admin(&self, database: &str) -> Result<PgConnection> {
        let secret = self.secret("fixture.pass")?;
        if ["PGOPTIONS", "PGSSLCERT", "PGSSLKEY", "PGPASSWORD"]
            .iter()
            .any(|key| std::env::var_os(key).is_some())
        {
            return Err("拒絕外部連線覆寫".into());
        }
        let options = PgConnectOptions::new_without_pgpass()
            .host("127.0.0.1")
            .hostaddr(std::net::Ipv4Addr::LOCALHOST)
            .port(self.port)
            .database(database)
            .username(&self.owner)
            .password(secret.expose_secret())
            .ssl_mode(PgSslMode::VerifyFull)
            .ssl_root_cert(self.directory.join("ca.crt"))
            .disable_statement_logging();
        let mut connection = timeout(Duration::from_secs(5), PgConnection::connect_with(&options))
            .await?
            .map_err(|_| "無法驗證本機測試叢集")?;
        let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int4")
            .fetch_one(&mut connection)
            .await?;
        assert_eq!(version, self.version);
        Ok(connection)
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
        sqlx::query(AssertSqlSafe(create))
            .execute(&mut admin)
            .await?;
        let fixture = Fixture {
            cluster: self,
            name,
        };
        let prepared = fixture.restrict().await;
        let outcome = match prepared {
            Ok(()) => attempt(&fixture).await,
            Err(error) => Err(error),
        };
        sqlx::query(AssertSqlSafe(remove))
            .execute(&mut admin)
            .await?;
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
