use ferrum_db::{Failure, Isolation};
use sqlx::{Connection, PgConnection};
use tokio::time::{Instant, timeout_at};

use crate::{Database, PostgresError, Role, TransactionError, error::commit_failure};

#[cfg(test)]
mod tests;

fn begin(isolation: Isolation) -> &'static str {
    match isolation {
        Isolation::ReadCommitted => "BEGIN ISOLATION LEVEL READ COMMITTED",
        Isolation::RepeatableRead => "BEGIN ISOLATION LEVEL REPEATABLE READ",
        Isolation::Serializable => "BEGIN ISOLATION LEVEL SERIALIZABLE",
    }
}

impl Database {
    /// 服務角色的基礎設施轉接器在同一交易執行受信任的固定操作。回呼不得控制交易或改變角色。
    /// 須傳入呼叫者的絕對截止時間（同時接受 [`std::time::Instant`] 與 [`tokio::time::Instant`]）。提交中止或失聯須先核對業務結果，沒有自動重播。
    ///
    /// ```no_run
    /// # async fn example(database:&ferrum_db_postgres::Database)->Result<(),ferrum_db_postgres::PostgresError>{
    /// use ferrum_db::Isolation;
    /// use std::time::{Duration,Instant};
    /// let until=Instant::now()+Duration::from_secs(1);
    /// let value:i32=database.transaction(Isolation::ReadCommitted,until,async |connection|{
    ///     sqlx::query_scalar("SELECT 1").fetch_one(connection).await
    /// }).await?;
    /// assert_eq!(value,1);
    /// # Ok(())}
    /// ```
    pub async fn transaction<T>(
        &self,
        isolation: Isolation,
        deadline: impl Into<Instant>,
        work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, sqlx::Error>,
    ) -> Result<T, PostgresError> {
        self.try_transaction(isolation, deadline, async |conn| {
            work(conn).await.map_err(PostgresError::from)
        })
        .await
        .map_err(|err| match err {
            TransactionError::Database(db) | TransactionError::Application(db) => db,
        })
    }

    /// 支援領域自訂錯誤的交易入口。回呼回傳應用層錯誤時會觸發交易回復並完整保留該錯誤。
    ///
    /// `deadline` 同時接受 [`std::time::Instant`] 與 [`tokio::time::Instant`]。
    pub async fn try_transaction<T, E>(
        &self,
        isolation: Isolation,
        deadline: impl Into<Instant>,
        work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
    ) -> Result<T, TransactionError<E>> {
        if self.role != Role::Service {
            return Err(Failure::Denied.into());
        }
        let until = deadline.into().min(self.deadline());
        let mut lease = self.checkout(until).await?;
        let mut tx = timeout_at(until, lease.connection.begin_with(begin(isolation)))
            .await
            .map_err(|_| PostgresError::from(Failure::Timeout))?
            .map_err(PostgresError::from)?;
        let result = timeout_at(until, async {
            let value = work(&mut tx).await;
            if value.is_ok() {
                sqlx::query!("SELECT 1 AS \"active!\"")
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| TransactionError::Database(e.into()))?;
            }
            value.map_err(TransactionError::Application)
        })
        .await
        .map_err(|_| PostgresError::from(Failure::Timeout))?;
        match result {
            Ok(value) => {
                if Instant::now() >= until {
                    return Err(Failure::Timeout.into());
                }
                timeout_at(until, tx.commit())
                    .await
                    .map_err(|_| PostgresError::from(Failure::CommitUnknown))?
                    .map_err(commit_failure)?;
                lease.recycle();
                Ok(value)
            }
            Err(error) => {
                timeout_at(until, tx.rollback())
                    .await
                    .map_err(|_| PostgresError::from(Failure::Rollback))?
                    .map_err(|_| PostgresError::from(Failure::Rollback))?;
                lease.recycle();
                Err(error)
            }
        }
    }

    /// 執行無顯式交易包裝的單次查詢（適用於唯讀查詢），仍受連線池許可與截止時間約束。
    ///
    /// `deadline` 同時接受 [`std::time::Instant`] 與 [`tokio::time::Instant`]。
    pub async fn query<T>(
        &self,
        deadline: impl Into<Instant>,
        work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, sqlx::Error>,
    ) -> Result<T, PostgresError> {
        if self.role != Role::Service {
            return Err(Failure::Denied.into());
        }
        let until = deadline.into().min(self.deadline());
        let mut lease = self.checkout(until).await?;
        let value = timeout_at(until, work(&mut lease.connection))
            .await
            .map_err(|_| Failure::Timeout)??;
        lease.recycle();
        Ok(value)
    }
}
