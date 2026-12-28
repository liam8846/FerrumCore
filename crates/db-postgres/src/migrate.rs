use ferrum_db::Failure;
use ferrum_migration::{Applied, Migration, MigrationError, MigrationMode, Plan, Revision};
use sqlx::{Connection, PgConnection};
use tokio::time::{Instant, timeout_at};

use crate::{Database, PostgresError, Role, error::commit_failure};

#[cfg(test)]
mod tests;

impl Database {
    /// 僅比對版本、成功結果、前置依賴及校驗碼。不建立歷史表，也不套用缺少的操作。
    ///
    /// ```no_run
    /// # async fn check(db:&ferrum_db_postgres::Database, plan:&ferrum_migration::Plan)
    /// # ->Result<(),ferrum_db_postgres::PostgresError>{
    /// db.compatible(plan).await?;
    /// # Ok(())}
    /// ```
    pub async fn compatible(&self, plan: &Plan) -> Result<(), PostgresError> {
        self.compatible_until(plan, self.deadline().into_std())
            .await
    }

    /// 以同一父截止時間限制借用、連線身分複驗及歷史比對。逾期拒絕就緒。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_db_postgres::PostgresError> {
    /// use ferrum_db_postgres::{Database, PostgresError, Role};
    /// use ferrum_migration::Plan;
    /// async fn ready(plan: &Plan, end: std::time::Instant) -> Result<(), PostgresError> {
    ///     let service = Database::connect_from_env_until(Role::Service, end).await?;
    ///     service.compatible_until(plan, end).await
    /// }
    /// let plan = Plan::new([])?;
    /// assert_eq!(ready(&plan, std::time::Instant::now()).await, Err(ferrum_db::Failure::Timeout.into()));
    /// # Ok(()) }
    /// ```
    pub async fn compatible_until(
        &self,
        plan: &Plan,
        parent: std::time::Instant,
    ) -> Result<(), PostgresError> {
        let deadline = self.deadline().min(parent.into());
        let mut lease = self.checkout_verified(deadline).await?;
        let rows = timeout_at(deadline, history(&mut lease.connection))
            .await
            .map_err(|_| Failure::Timeout)??;
        lease.recycle();
        if !plan.pending(&rows)?.is_empty() {
            return Err(MigrationError::Missing.into());
        }
        if Instant::now() >= deadline {
            return Err(Failure::Timeout.into());
        }
        Ok(())
    }

    /// 僅允許遷移角色。獨占同一資料庫的執行權，逐筆先記錄進行中，再原子提交結構及成功紀錄。
    /// 中斷或失敗後須先由操作者查明歷史狀態，禁止自動重跑未確認的步驟。
    ///
    /// ```no_run
    /// # async fn apply(db:&ferrum_db_postgres::Database, plan:&ferrum_migration::Plan)
    /// # ->Result<(),ferrum_db_postgres::PostgresError>{
    /// let changed=db.migrate(plan).await?;
    /// assert!(changed<=plan.ordered().len());
    /// # Ok(())}
    /// ```
    pub async fn migrate(&self, plan: &Plan) -> Result<usize, PostgresError> {
        if self.role != Role::Migrator {
            return Err(Failure::Denied.into());
        }
        let deadline = self.deadline();
        let mut lease = self.checkout_verified(deadline).await?;
        let conn = &mut *lease.connection;
        let pending = timeout_at(deadline, prepare(conn, plan))
            .await
            .map_err(|_| Failure::Timeout)??;
        for step in &pending {
            apply(conn, step, deadline).await?;
        }
        let unlocked = timeout_at(
            deadline,
            sqlx::query_scalar!("SELECT pg_advisory_unlock(1178949965, 1) AS \"unlocked!\"")
                .fetch_one(conn),
        )
        .await
        .map_err(|_| Failure::Timeout)??;
        if !unlocked {
            return Err(PostgresError::Locked);
        }
        lease.recycle();
        Ok(pending.len())
    }
}

async fn prepare<'a>(
    conn: &mut PgConnection,
    plan: &'a Plan,
) -> Result<Vec<&'a Migration>, PostgresError> {
    let locked = sqlx::query_scalar!("SELECT pg_try_advisory_lock(1178949965, 1) AS \"acquired!\"")
        .fetch_one(&mut *conn)
        .await?;
    if !locked {
        return Err(PostgresError::Locked);
    }
    let mut bootstrap = conn.begin().await?;
    sqlx::raw_sql(include_str!("../sql/history.sql"))
        .execute(&mut *bootstrap)
        .await?;
    let pending = plan.pending(&history(&mut bootstrap).await?)?;
    bootstrap.commit().await.map_err(commit_failure)?;
    Ok(pending)
}

fn decode(
    module: &str,
    version: i64,
    checksum: Vec<u8>,
    succeeded: bool,
) -> Result<Applied, MigrationError> {
    let version = u32::try_from(version).map_err(|_| MigrationError::History)?;
    Ok(Applied {
        revision: Revision::new(module, version)?,
        checksum: checksum.try_into().map_err(|_| MigrationError::History)?,
        succeeded,
    })
}

async fn history(conn: &mut PgConnection) -> Result<Vec<Applied>, PostgresError> {
    let rows = sqlx::query!(
        r#"SELECT module, version, checksum, outcome = 'applied' AS "succeeded!"
           FROM ferrum_meta.migrations ORDER BY module, version LIMIT 257"#
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| decode(&row.module, row.version, row.checksum, row.succeeded))
        .collect::<Result<_, _>>()?)
}

async fn record_start(conn: &mut PgConnection, step: &Migration) -> Result<(), PostgresError> {
    let revision = step.revision();
    let result = sqlx::query!(
        "INSERT INTO ferrum_meta.migrations (module, version, checksum) VALUES ($1, $2, $3)",
        revision.module().as_str(),
        i64::from(revision.version()),
        step.checksum().as_slice()
    )
    .execute(conn)
    .await
    .map_err(commit_failure)?;
    ensure_one(result.rows_affected())
}

async fn finish(
    conn: &mut PgConnection,
    step: &Migration,
    outcome: &str,
) -> Result<(), PostgresError> {
    let revision = step.revision();
    let result = sqlx::query!(
        "UPDATE ferrum_meta.migrations SET outcome = $4, finished_at = clock_timestamp()
         WHERE module = $1 AND version = $2 AND checksum = $3 AND outcome = 'running'",
        revision.module().as_str(),
        i64::from(revision.version()),
        step.checksum().as_slice(),
        outcome
    )
    .execute(conn)
    .await?;
    ensure_one(result.rows_affected())
}

fn ensure_one(changed: u64) -> Result<(), PostgresError> {
    if changed == 1 {
        Ok(())
    } else {
        Err(MigrationError::History.into())
    }
}

async fn apply(
    conn: &mut PgConnection,
    step: &Migration,
    deadline: Instant,
) -> Result<(), PostgresError> {
    if Instant::now() >= deadline {
        return Err(Failure::Timeout.into());
    }
    timeout_at(deadline, record_start(conn, step))
        .await
        .map_err(|_| Failure::CommitUnknown)??;
    match step.mode() {
        MigrationMode::Transactional => apply_transactional(conn, step, deadline).await,
        MigrationMode::NonTransactional => apply_non_transactional(conn, step, deadline).await,
    }
}

async fn apply_transactional(
    conn: &mut PgConnection,
    step: &Migration,
    deadline: Instant,
) -> Result<(), PostgresError> {
    let mut tx = timeout_at(deadline, conn.begin())
        .await
        .map_err(|_| Failure::Timeout)??;
    let result = timeout_at(deadline, sqlx::query(step.sql()).execute(&mut *tx))
        .await
        .map_err(|_| Failure::Timeout)?;
    if let Err(error) = result {
        timeout_at(deadline, tx.rollback())
            .await
            .map_err(|_| Failure::Rollback)?
            .map_err(|_| Failure::Rollback)?;
        timeout_at(deadline, finish(conn, step, "failed"))
            .await
            .map_err(|_| Failure::CommitUnknown)??;
        return Err(error.into());
    }
    timeout_at(deadline, finish(&mut tx, step, "applied"))
        .await
        .map_err(|_| Failure::Timeout)??;
    timeout_at(deadline, tx.commit())
        .await
        .map_err(|_| Failure::CommitUnknown)?
        .map_err(commit_failure)?;
    Ok(())
}

async fn apply_non_transactional(
    conn: &mut PgConnection,
    step: &Migration,
    deadline: Instant,
) -> Result<(), PostgresError> {
    let result = timeout_at(deadline, sqlx::query(step.sql()).execute(&mut *conn))
        .await
        .map_err(|_| Failure::CommitUnknown)?;
    if let Err(error) = result {
        timeout_at(deadline, finish(conn, step, "failed"))
            .await
            .map_err(|_| Failure::CommitUnknown)??;
        return Err(error.into());
    }
    timeout_at(deadline, finish(conn, step, "applied"))
        .await
        .map_err(|_| Failure::CommitUnknown)??;
    Ok(())
}
