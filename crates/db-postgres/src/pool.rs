use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrum_db::{Engine, Failure, PoolBudget};
use sqlx::{
    Executor, PgConnection, PgPool, Postgres, pool::PoolConnection, postgres::PgPoolOptions,
};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::{Instant, timeout, timeout_at};

use crate::{ConnectionSettings, PostgresError, Role};

#[cfg(test)]
mod tests;

const RESET_SESSION: &str = "CLOSE ALL; RESET ALL; UNLISTEN *; SELECT pg_advisory_unlock_all(); DISCARD SEQUENCES; DISCARD TEMP";

/// 同一角色與用途共用的池。未取得許可前不向 SQLx 排隊。
pub struct Database {
    pub(crate) role: Role,
    pub(crate) budget: PoolBudget,
    instances: u32,
    pool: PgPool,
    admissions: Semaphore,
    connect_error: Arc<Mutex<Option<PostgresError>>>,
}

pub(crate) struct Lease<'a> {
    pub(crate) connection: PoolConnection<Postgres>,
    _permit: SemaphorePermit<'a>,
    reusable: bool,
}

impl Lease<'_> {
    pub(crate) fn recycle(mut self) {
        self.reusable = true;
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if !self.reusable {
            self.connection.close_on_drop();
        }
    }
}

impl Database {
    /// 在包含讀取受控檔案的絕對期限內建立必要連線，逾期不再借用連線。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() {
    /// use ferrum_db_postgres::{Database, Role};
    /// let end = std::time::Instant::now();
    /// assert!(Database::connect_from_env_until(Role::Service, end).await.is_err());
    /// # }
    /// ```
    pub async fn connect_from_env_until(
        role: Role,
        parent: std::time::Instant,
    ) -> Result<Self, PostgresError> {
        let end = Instant::from_std(parent);
        if Instant::now() >= end {
            return Err(Failure::Timeout.into());
        }
        let settings = timeout_at(end, ConnectionSettings::from_env_until(role, parent))
            .await
            .map_err(|_| Failure::Timeout)??;
        Self::connect_before(settings, end).await
    }

    /// 驗證主庫、角色、TLS 與節點容量後才交付可用連線池。不會修改結構。
    ///
    /// ```no_run
    /// # async fn example()->Result<(),ferrum_db_postgres::PostgresError>{
    /// use ferrum_db_postgres::{ConnectionSettings,Database,Role};
    /// let database=Database::connect(ConnectionSettings::from_env(Role::Service).await?).await?;
    /// database.close().await?;
    /// # Ok(())}
    /// ```
    pub async fn connect(settings: ConnectionSettings) -> Result<Self, PostgresError> {
        let end = Instant::now() + settings.budget.operation();
        Self::connect_before(settings, end).await
    }

    async fn connect_before(
        settings: ConnectionSettings,
        end: Instant,
    ) -> Result<Self, PostgresError> {
        let budget = settings.budget;
        let role = settings.role;
        let instances = settings.instances;
        let end = end.min(Instant::now() + budget.operation());
        let reset = if settings.statement_cache == 0 {
            "DISCARD ALL"
        } else {
            RESET_SESSION
        };
        let options = settings.options_until(end.into_std()).await?;
        let connect_error = Arc::new(Mutex::new(None));
        let recorded = Arc::clone(&connect_error);
        let pool = PgPoolOptions::new()
            .min_connections(0)
            .max_connections(u32::from(budget.maximum()))
            .acquire_timeout(budget.acquire())
            .idle_timeout(Duration::from_secs(60))
            .max_lifetime(Duration::from_secs(900))
            .after_connect(move |connection, _| {
                let recorded = Arc::clone(&recorded);
                Box::pin(async move {
                    match timeout(
                        budget.acquire(),
                        verify_connection(connection, role, budget, instances),
                    )
                    .await
                    {
                        Ok(Ok(())) => Ok(()),
                        Ok(Err(error)) => {
                            if let Ok(mut slot) = recorded.lock() {
                                *slot = Some(error);
                            }
                            Err(sqlx::Error::Configuration("session verification".into()))
                        }
                        Err(_) => {
                            if let Ok(mut slot) = recorded.lock() {
                                *slot = Some(Failure::Timeout.into());
                            }
                            Err(sqlx::Error::PoolTimedOut)
                        }
                    }
                })
            })
            .after_release(move |connection, _| {
                Box::pin(async move {
                    let cleaned =
                        timeout(budget.acquire(), reset_connection(connection, reset)).await;
                    Ok(matches!(cleaned, Ok(Ok(()))))
                })
            })
            .connect_lazy_with(options);
        let database = Self {
            role,
            budget,
            instances,
            pool,
            admissions: Semaphore::new(budget.admissions()),
            connect_error,
        };
        database
            .checkout(end.min(database.deadline()))
            .await?
            .recycle();
        Ok(database)
    }

    /// 取得以連線池單次操作預算計算的預設絕對截止時間。
    pub fn operation_deadline(&self) -> Instant {
        self.deadline()
    }

    pub(crate) fn deadline(&self) -> Instant {
        Instant::now() + self.budget.operation()
    }

    pub(crate) async fn checkout(&self, deadline: Instant) -> Result<Lease<'_>, PostgresError> {
        let until = deadline.min(Instant::now() + self.budget.acquire());
        if until <= Instant::now() {
            return Err(Failure::Timeout.into());
        }
        let permit = self
            .admissions
            .try_acquire()
            .map_err(|_| Failure::Saturated)?;
        let connection = match timeout_at(until, self.pool.acquire()).await {
            Ok(Ok(conn)) => conn,
            Ok(Err(error)) => {
                if let Ok(mut slot) = self.connect_error.lock()
                    && let Some(recorded) = slot.take()
                {
                    return Err(recorded);
                }
                return Err(error.into());
            }
            Err(_) => return Err(Failure::Timeout.into()),
        };
        let lease = Lease {
            connection,
            _permit: permit,
            reusable: false,
        };
        if Instant::now() >= until {
            return Err(Failure::Timeout.into());
        }
        Ok(lease)
    }

    pub(crate) async fn checkout_verified(
        &self,
        deadline: Instant,
    ) -> Result<Lease<'_>, PostgresError> {
        let until = deadline.min(Instant::now() + self.budget.acquire());
        let mut lease = self.checkout(until).await?;
        timeout_at(
            until,
            verify_connection(
                &mut lease.connection,
                self.role,
                self.budget,
                self.instances,
            ),
        )
        .await
        .map_err(|_| Failure::Timeout)??;
        if Instant::now() >= until {
            return Err(Failure::Timeout.into());
        }
        Ok(lease)
    }

    /// 停止接收新工作，等候池中借出的連線歸還。逾時會明確回報。
    pub async fn close(&self) -> Result<(), PostgresError> {
        self.close_until(self.deadline().into_std()).await
    }

    /// 在父層或連線池較早期限內停止借用並關閉。逾期仍先關閉准入，回報關閉尚未確認。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() {
    /// use ferrum_db_postgres::{Database, PostgresError, Role};
    /// async fn finish(startup: Result<Database, PostgresError>, end: std::time::Instant)
    ///     -> Result<(), PostgresError> {
    ///     startup?.close_until(end).await
    /// }
    /// let end = std::time::Instant::now();
    /// let startup = Database::connect_from_env_until(Role::Service, end).await;
    /// assert_eq!(finish(startup, end).await, Err(ferrum_db::Failure::Timeout.into()));
    /// # }
    /// ```
    pub async fn close_until(&self, parent: std::time::Instant) -> Result<(), PostgresError> {
        self.admissions.close();
        let end = self.deadline().min(parent.into());
        if Instant::now() >= end {
            return Err(Failure::Timeout.into());
        }
        timeout_at(end, self.pool.close())
            .await
            .map_err(|_| PostgresError::CloseUnknown)?;
        if Instant::now() >= end {
            return Err(PostgresError::CloseUnknown);
        }
        Ok(())
    }
}

async fn reset_connection(connection: &mut PgConnection, reset: &'static str) -> sqlx::Result<()> {
    connection.execute(reset).await?;
    if connection
        .server_version_num()
        .is_none_or(|version| version >= 170_000)
    {
        connection.execute(
            "SELECT pg_catalog.set_config('transaction_timeout', pg_catalog.current_setting('statement_timeout'), false)
             WHERE pg_catalog.current_setting('server_version_num')::int4 >= 170000",
        ).await?;
    }
    Ok(())
}

async fn verify_connection(
    connection: &mut PgConnection,
    role: Role,
    budget: PoolBudget,
    instances: u32,
) -> Result<(), PostgresError> {
    let row = sqlx::query_file!("sql/session.sql")
        .fetch_one(connection)
        .await?;
    if !Engine::Postgres.accepts(row.version) || !row.primary_tls {
        return Err(Failure::Incompatible.into());
    }
    if row.identity != role.name() || row.elevated || row.ddl != (role == Role::Migrator) {
        return Err(Failure::Denied.into());
    }
    let total = u32::try_from(row.capacity).map_err(|_| Failure::Budget)?;
    let reserved = u32::try_from(row.reserved).map_err(|_| Failure::Budget)?;
    let extra = match role {
        Role::Service => 2,
        Role::Migrator => 9,
    };
    Ok(budget.check_node(total, instances, 2, reserved.saturating_add(extra))?)
}
