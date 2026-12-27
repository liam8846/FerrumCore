use ferrum_db::{Failure, Isolation, PoolBudget};
use ferrum_db_postgres::{Database, PostgresError, Role};
use sqlx::PgConnection;
use std::time::Duration;
use tokio::time::{Instant, timeout};

use super::{
    Result,
    fixture::{Fixture, deadline},
};

pub(super) async fn prepare(fixture: &Fixture<'_>) -> Result<Database> {
    let writer = fixture.connect(Role::Migrator).await?;
    writer
        .migrate(&ferrum_module_example::migrations()?)
        .await?;
    writer.close().await?;
    let mut admin = fixture.admin().await?;
    for grant in [
        "GRANT USAGE ON SCHEMA ferrum_example TO ferrum_service",
        "GRANT SELECT,INSERT ON ferrum_example.greetings TO ferrum_service",
    ] {
        sqlx::query(grant).execute(&mut admin).await?;
    }
    fixture.connect(Role::Service).await
}

pub(super) async fn insert(
    connection: &mut PgConnection,
    key: &str,
    message: &str,
) -> sqlx::Result<u64> {
    let result =
        sqlx::query("INSERT INTO ferrum_example.greetings (operation_id,message) VALUES ($1,$2)")
            .bind(key)
            .bind(message)
            .execute(connection)
            .await?;
    Ok(result.rows_affected())
}

pub(super) async fn count(database: &Database) -> Result<i64> {
    Ok(database
        .transaction(Isolation::RepeatableRead, deadline(), async |conn| {
            sqlx::query_scalar("SELECT count(*) FROM ferrum_example.greetings")
                .fetch_one(conn)
                .await
        })
        .await?)
}

pub(super) async fn rollback(fixture: &Fixture<'_>) -> Result {
    let database = prepare(fixture).await?;
    let failed = database
        .transaction(Isolation::Serializable, deadline(), async |conn| {
            insert(conn, "op1", "有效資料").await?;
            insert(conn, "op2", "").await
        })
        .await;
    assert_eq!(failed, Err(Failure::Constraint.into()));
    assert_eq!(count(&database).await?, 0);
    let caught = database
        .transaction(Isolation::Serializable, deadline(), async |conn| {
            insert(conn, "op1", "有效資料").await?;
            let _ = insert(conn, "op2", "").await;
            Ok(())
        })
        .await;
    assert!(caught.is_err());
    assert_eq!(count(&database).await?, 0);
    let mode: String = database
        .transaction(Isolation::Serializable, deadline(), async |conn| {
            sqlx::query_scalar("SHOW transaction_isolation")
                .fetch_one(conn)
                .await
        })
        .await?;
    assert_eq!(mode, "serializable");
    database.close().await?;
    Ok(())
}

pub(super) async fn pool_reuse(fixture: &Fixture<'_>) -> Result {
    let budget = PoolBudget::new(1, 0, Duration::from_secs(1), Duration::from_secs(3))?;
    for cache in [0, 64] {
        let settings = fixture
            .settings(Role::Service)
            .await?
            .with_budget(budget)
            .with_statement_cache(cache);
        let database = Database::connect(settings).await?;
        let pid = database
            .query(deadline(), async |conn| {
                sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                    .fetch_one(conn)
                    .await
            })
            .await?;
        for _ in 0..3 {
            let (backend, statement, transaction) = database
                .transaction(
                    Isolation::ReadCommitted,
                    deadline(),
                    check_and_change_timeouts,
                )
                .await?;
            assert_eq!(backend, pid, "回收後必須重用同一條連線");
            assert_eq!(statement, "3s");
            let expected = (fixture.cluster.version >= 170000).then_some("3s");
            assert_eq!(
                transaction.as_deref(),
                expected,
                "版本 {} 快取 {cache}",
                fixture.cluster.version
            );
        }
        database.close().await?;
        println!(
            "\n通過 PostgreSQL {} 同一連線三次重借，快取 {cache}",
            fixture.cluster.version
        );
    }
    Ok(())
}

async fn check_and_change_timeouts(
    conn: &mut PgConnection,
) -> sqlx::Result<(i32, String, Option<String>)> {
    let values: (i32, String, Option<String>) = sqlx::query_as(
        "SELECT pg_backend_pid(), current_setting('statement_timeout'), current_setting('transaction_timeout',true)"
    ).fetch_one(&mut *conn).await?;
    sqlx::query("SET statement_timeout = '7s'")
        .execute(&mut *conn)
        .await?;
    if values.2.is_some() {
        sqlx::query("SET transaction_timeout = '8s'")
            .execute(conn)
            .await?;
    }
    Ok(values)
}

pub(super) async fn contention(fixture: &Fixture<'_>) -> Result {
    let database = prepare(fixture).await?;
    let barrier = tokio::sync::Barrier::new(2);
    let compete = async || {
        database
            .transaction(Isolation::ReadCommitted, deadline(), async |connection| {
                barrier.wait().await;
                insert(connection, "same-key", "唯一資料").await
            })
            .await
    };
    let (a, b) = tokio::join!(compete(), compete());
    let duplicate = Err(PostgresError::Database(Failure::Duplicate));
    assert!((a == Ok(1) && b == duplicate) || (b == Ok(1) && a == duplicate));
    assert_eq!(count(&database).await?, 1);
    database.close().await?;
    Ok(())
}

pub(super) async fn capacity(fixture: &Fixture<'_>) -> Result {
    prepare(fixture).await?.close().await?;
    let budget = PoolBudget::new(1, 0, Duration::from_secs(1), Duration::from_secs(3))?;
    let database =
        Database::connect(fixture.settings(Role::Service).await?.with_budget(budget)).await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let work = database.transaction(Isolation::ReadCommitted, deadline(), async move |conn| {
        insert(conn, "cancelled", "暫存").await?;
        let _ = tx.send(());
        std::future::pending::<sqlx::Result<()>>().await
    });
    {
        tokio::pin!(work);
        tokio::select! {
            result=&mut work=>return Err(format!("被取消前即結束 {result:?}").into()),
            ready=timeout(Duration::from_secs(2),rx)=>ready??,
        }
        let rejected = database
            .transaction(Isolation::ReadCommitted, deadline(), async |_| Ok(()))
            .await;
        assert_eq!(rejected, Err(Failure::Saturated.into()));
    }
    assert_eq!(count(&database).await?, 0);
    let until = Instant::now() + Duration::from_millis(250);
    let expired = database
        .transaction(Isolation::ReadCommitted, until, async |conn| {
            sqlx::query("SELECT pg_sleep(0.7)").execute(conn).await?;
            Ok(())
        })
        .await;
    assert_eq!(expired, Err(Failure::Timeout.into()));
    assert_eq!(count(&database).await?, 0);
    let first = database
        .transaction(Isolation::ReadCommitted, deadline(), async |conn| {
            sqlx::query("SET application_name='temporary'")
                .execute(&mut *conn)
                .await?;
            sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                .fetch_one(conn)
                .await
        })
        .await?;
    let (second, name): (i32, String) = database
        .transaction(Isolation::ReadCommitted, deadline(), async |conn| {
            sqlx::query_as("SELECT pg_backend_pid(), current_setting('application_name')")
                .fetch_one(conn)
                .await
        })
        .await?;
    assert_eq!(first, second);
    assert_eq!(name, "ferrum_service");
    database.close().await?;
    Ok(())
}
