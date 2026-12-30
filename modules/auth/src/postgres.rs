use std::collections::hash_map::RandomState;
use std::num::NonZeroU64;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrum_db_postgres::{Database, Isolation, PostgresError, TransactionError};
use ferrum_error::{ErrorCategory, FerrumError};
use sqlx::PgConnection;

use crate::{AccountId, AccountVersion, AuthError, login::check};

mod accounts;
mod cleanup;
use cleanup::Batch;
pub use cleanup::CleanupStats;
mod sessions;
#[cfg(test)]
mod tests;

/// 由受信任的呼叫端保留至確認提交結果，不可作為認證憑證。
#[derive(Clone, Copy)]
pub struct OperationId([u8; 16]);

impl OperationId {
    /// 每次異動前產生獨立識別碼，系統亂數不可用時拒絕操作。
    ///
    /// ```
    /// assert!(ferrum_module_auth::OperationId::generate().is_ok());
    /// ```
    pub fn generate() -> Result<Self, AuthError> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| AuthError::Unavailable)?;
        Ok(Self(bytes))
    }
}

/// 小寫 ASCII 權限名稱，最多 64 位元組。
#[derive(Clone, Eq, PartialEq)]
pub struct Permission(String);

impl std::str::FromStr for Permission {
    type Err = AuthError;

    fn from_str(raw: &str) -> Result<Self, AuthError> {
        if raw.len() > 64
            || !raw.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !raw.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
            })
        {
            return Err(AuthError::InvalidRecord);
        }
        Ok(Self(raw.to_owned()))
    }
}

impl Permission {
    /// 已驗證的權限名稱。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 借用服務角色連線池，不擁有背景工作。所有時間及狀態以主庫為準。
pub struct PostgresStore<'a> {
    db: &'a Database,
    decoys: RandomState,
    operation: Option<OperationId>,
}

impl<'a> PostgresStore<'a> {
    /// 建立儲存配接器。非服務角色會在操作時遭拒。
    ///
    /// ```
    /// # fn example(db: &ferrum_db_postgres::Database) {
    /// let store = ferrum_module_auth::PostgresStore::new(db);
    /// # }
    /// ```
    pub fn new(db: &'a Database) -> Self {
        Self {
            db,
            decoys: RandomState::new(),
            operation: None,
        }
    }

    #[cfg(feature = "http")]
    pub(crate) fn with_decoys(db: &'a Database, decoys: RandomState) -> Self {
        Self {
            db,
            decoys,
            operation: None,
        }
    }

    /// 為單次帳號異動、登入決策、輪替或撤銷保留查證識別碼。重用將使整筆交易回復。
    ///
    /// ```
    /// # fn example(store: &ferrum_module_auth::PostgresStore, id: ferrum_module_auth::OperationId) {
    /// let operation = store.tracked(id);
    /// # }
    /// ```
    pub fn tracked(&self, id: OperationId) -> Self {
        Self {
            db: self.db,
            decoys: self.decoys.clone(),
            operation: Some(id),
        }
    }

    /// 查證近 24 小時的交易是否已提交。查無資料可能仍在提交或已到期，不可據此重送。
    /// 失敗登入的計數也會提交，紀錄本身不代表登入成功。
    ///
    /// ```
    /// # async fn example(store: &ferrum_module_auth::PostgresStore<'_>, id: ferrum_module_auth::OperationId, until: std::time::Instant) {
    /// let result = store.committed(id, until).await;
    /// # }
    /// ```
    pub async fn committed(&self, id: OperationId, deadline: Instant) -> Result<bool, AuthError> {
        check(deadline)?;
        self.db
            .query(deadline, async |conn| {
                sqlx::query_scalar!(
                    r#"SELECT EXISTS(SELECT FROM ferrum_auth.operations
                WHERE id=$1 AND expires>clock_timestamp()) AS "committed!""#,
                    id.0.as_slice()
                )
                .fetch_one(conn)
                .await
            })
            .await
            .map_err(database)
    }

    async fn transaction<T>(
        &self,
        deadline: Instant,
        work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, AuthError>,
    ) -> Result<T, AuthError> {
        check(deadline)?;
        self.db
            .try_transaction(Isolation::ReadCommitted, deadline, work)
            .await
            .map_err(|e| match e {
                TransactionError::Database(error) => database(error),
                TransactionError::Application(error) => error,
            })
    }

    async fn mutate<T>(
        &self,
        deadline: Instant,
        work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, AuthError>,
    ) -> Result<T, AuthError> {
        self.transaction(deadline, async move |conn| {
            let result = work(conn).await?;
            self.record_operation(conn).await?;
            Ok(result)
        })
        .await
    }

    async fn record_operation(&self, conn: &mut PgConnection) -> Result<(), AuthError> {
        if let Some(id) = self.operation {
            sqlx::query!(
                "INSERT INTO ferrum_auth.operations(id) VALUES ($1)",
                id.0.as_slice()
            )
            .execute(conn)
            .await
            .map_err(query)?;
        }
        Ok(())
    }

    /// 每秒最多執行一批清理，由呼叫端持有並等待此工作。收到停機訊號後排空當前批次。
    /// 尚未開始寫入就失去連線時，排程退避至最多 30 秒。寫入後失敗立即停止，禁止重送未明交易。
    ///
    /// ```
    /// # async fn example(store: &ferrum_module_auth::PostgresStore<'_>) {
    /// let result = store.run_cleanup(std::future::ready(())).await;
    /// # }
    /// ```
    pub async fn run_cleanup(&self, shutdown: impl Future<Output = ()>) -> Result<(), AuthError> {
        self.run_observed(shutdown, &CleanupStats::default()).await
    }

    pub(crate) async fn run_observed(
        &self,
        shutdown: impl Future<Output = ()>,
        stats: &CleanupStats,
    ) -> Result<(), AuthError> {
        schedule_cleanup(
            shutdown,
            stats,
            || async {
                let mut started = false;
                let deadline = self.db.operation_deadline().into_std();
                let result = self.cleanup_once(deadline, &mut started).await;
                cleanup_outcome(started, result)
            },
            || cleanup::sample(self.db),
        )
        .await
    }

    /// 單次最多各清理 128 筆失效工作階段及過期查證紀錄。呼叫端可取消或停止排程。
    /// 其他副本正在清理時直接回傳零。逾時須先查證，清理進度不影響驗證期限。
    ///
    /// ```
    /// # async fn example(store: &ferrum_module_auth::PostgresStore<'_>, until: std::time::Instant) {
    /// let result = store.cleanup(until).await;
    /// # }
    /// ```
    pub async fn cleanup(&self, deadline: Instant) -> Result<u64, AuthError> {
        let mut started = false;
        Ok(self
            .cleanup_once(deadline, &mut started)
            .await?
            .map_or(0, |batch| batch.deleted))
    }

    async fn cleanup_once(
        &self,
        deadline: Instant,
        started: &mut bool,
    ) -> Result<Option<Batch>, AuthError> {
        check(deadline)?;
        self.db
            .try_transaction(Isolation::ReadCommitted, deadline, async |conn| {
                let acquired = sqlx::query_scalar!(
                    "SELECT pg_try_advisory_xact_lock(1178949965, 2) AS \"acquired!\""
                )
                .fetch_one(&mut *conn)
                .await
                .map_err(PostgresError::from)?;
                if !acquired {
                    return Ok(None);
                }
                let now = clock_raw(conn).await?;
                *started = true;
                let sessions = sqlx::query!(
                    "DELETE FROM ferrum_auth.sessions WHERE id IN
                (SELECT id FROM ferrum_auth.sessions WHERE cleanup_at <= $1
                 ORDER BY cleanup_at,id LIMIT 128 FOR UPDATE SKIP LOCKED)",
                    now
                )
                .execute(&mut *conn)
                .await
                .map_err(PostgresError::from)?;
                let operations = sqlx::query!(
                    "DELETE FROM ferrum_auth.operations WHERE id IN
                (SELECT id FROM ferrum_auth.operations WHERE expires <= statement_timestamp()
                 ORDER BY expires,id LIMIT 128)"
                )
                .execute(&mut *conn)
                .await
                .map_err(PostgresError::from)?;
                Ok(Some(Batch {
                    deleted: sessions.rows_affected() + operations.rows_affected(),
                    full: sessions.rows_affected() == 128 || operations.rows_affected() == 128,
                }))
            })
            .await
            .map_err(|error| match error {
                TransactionError::Database(e)
                    if !*started && e.metadata().category() == ErrorCategory::Forbidden =>
                {
                    AuthError::Unavailable
                }
                TransactionError::Database(e) | TransactionError::Application(e) => {
                    cleanup::classify(e)
                }
            })
    }
}

enum Cleanup {
    Completed(Batch),
    Contended,
    Deferred,
}

fn cleanup_outcome(
    started: bool,
    result: Result<Option<Batch>, AuthError>,
) -> Result<Cleanup, AuthError> {
    match result {
        Ok(Some(batch)) => Ok(Cleanup::Completed(batch)),
        Ok(None) => Ok(Cleanup::Contended),
        Err(AuthError::Unavailable | AuthError::ResultUnknown) if !started => Ok(Cleanup::Deferred),
        Err(error) => Err(error),
    }
}

async fn schedule_cleanup<
    F: Future<Output = Result<Cleanup, AuthError>>,
    S: Future<Output = Option<Duration>>,
>(
    shutdown: impl Future<Output = ()>,
    stats: &CleanupStats,
    mut batch: impl FnMut() -> F,
    mut sample: impl FnMut() -> S,
) -> Result<(), AuthError> {
    let mut shutdown = std::pin::pin!(shutdown);
    let interval = Duration::from_secs(1);
    let mut delay = interval;
    let mut next_sample = tokio::time::Instant::now();
    let mut was_full = false;
    while tokio::time::timeout(delay, &mut shutdown).await.is_err() {
        stats.start();
        let start = Instant::now();
        delay = match batch().await {
            Ok(Cleanup::Completed(batch)) => {
                let full = batch.full;
                stats.success(batch, start.elapsed());
                if full != was_full || tokio::time::Instant::now() >= next_sample {
                    stats.observe(sample().await);
                    next_sample = tokio::time::Instant::now() + Duration::from_secs(10);
                }
                was_full = full;
                interval
            }
            Ok(Cleanup::Contended) => {
                stats.skip();
                interval
            }
            Ok(Cleanup::Deferred) => {
                let next = (delay * 2).min(Duration::from_secs(30));
                stats.defer(next);
                next
            }
            Err(error) => {
                stats.fail(error);
                return Err(error);
            }
        };
    }
    Ok(())
}

fn database(error: PostgresError) -> AuthError {
    match error.metadata().category() {
        ErrorCategory::ResultUnknown | ErrorCategory::Timeout | ErrorCategory::Cancelled => {
            AuthError::ResultUnknown
        }
        _ => AuthError::Unavailable,
    }
}

fn query(error: sqlx::Error) -> AuthError {
    if error
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation())
    {
        AuthError::Conflict
    } else {
        database(error.into())
    }
}

async fn clock(conn: &mut PgConnection) -> Result<i64, AuthError> {
    clock_raw(conn).await.map_err(database)
}

async fn clock_raw(conn: &mut PgConnection) -> Result<i64, PostgresError> {
    sqlx::query_scalar!(
        r#"SELECT (extract(epoch FROM clock_timestamp())*1000000)::bigint AS "now!""#
    )
    .fetch_one(conn)
    .await
    .map_err(PostgresError::from)
}

fn time(micros: i64) -> Result<SystemTime, AuthError> {
    UNIX_EPOCH
        .checked_add(Duration::from_micros(
            micros.try_into().map_err(|_| AuthError::InvalidRecord)?,
        ))
        .ok_or(AuthError::InvalidRecord)
}

fn positive(value: i64) -> Result<NonZeroU64, AuthError> {
    u64::try_from(value)
        .ok()
        .and_then(NonZeroU64::new)
        .ok_or(AuthError::InvalidRecord)
}

fn number(value: NonZeroU64) -> Result<i64, AuthError> {
    value.get().try_into().map_err(|_| AuthError::Denied)
}

fn version(id: i64, revision: i64) -> Result<AccountVersion, AuthError> {
    Ok(AccountVersion {
        account: AccountId(positive(id)?),
        revision: positive(revision)?,
    })
}
