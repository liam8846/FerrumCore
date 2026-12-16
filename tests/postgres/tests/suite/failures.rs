use std::fs;
use std::io::Write;
use std::time::Duration;

use ferrum_db::{Failure, Isolation, PoolBudget};
use ferrum_db_postgres::{ConnectionSettings, Database, Role};
use tokio::sync::Barrier;

use super::{
    Result,
    fixture::{Fixture, deadline},
    transactions::{count, insert, prepare},
};

pub(super) async fn permissions(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    let plan = ferrum_module_example::migrations()?;
    writer.migrate(&plan).await?;
    let result = writer
        .transaction(Isolation::ReadCommitted, deadline(), async |_| Ok(()))
        .await;
    assert_eq!(result, Err(Failure::Denied.into()));
    writer.close().await?;
    let service = fixture.connect(Role::Service).await?;
    let mut admin = fixture.admin().await?;
    service.compatible(&plan).await?;
    for (grant, revoke) in [
        (
            "GRANT UPDATE (outcome) ON ferrum_meta.migrations TO ferrum_service",
            "REVOKE UPDATE (outcome) ON ferrum_meta.migrations FROM ferrum_service",
        ),
        (
            "GRANT CREATE ON SCHEMA ferrum_example TO ferrum_service",
            "REVOKE CREATE ON SCHEMA ferrum_example FROM ferrum_service",
        ),
    ] {
        sqlx::query(grant).execute(&mut admin).await?;
        assert_eq!(service.compatible(&plan).await, Err(Failure::Denied.into()));
        sqlx::query(revoke).execute(&mut admin).await?;
        service.compatible(&plan).await?;
    }
    service.close().await?;
    let settings = fixture.settings(Role::Service).await?;
    let excessive = PoolBudget::new(256, 0, Duration::from_secs(1), Duration::from_secs(5))?;
    assert_eq!(
        Database::connect(settings.with_budget(excessive))
            .await
            .err(),
        Some(Failure::Budget.into())
    );
    Ok(())
}

pub(super) async fn untrusted(fixture: &Fixture<'_>) -> Result {
    let directory = &fixture.cluster.directory;
    let invalid = directory.join(format!("{}.crt", fixture.name));
    let mut file = fs::File::create_new(&invalid)?;
    file.write_all(b"-----BEGIN CERTIFICATE-----\nInvalid\n-----END CERTIFICATE-----\n")?;
    drop(file);
    let ca = directory.join("ca.crt");
    let password = directory.join("service.pass");
    let wrong = directory.join("migrator.pass");
    for (root, secret) in [(&invalid, &password), (&ca, &wrong)] {
        let settings = ConnectionSettings::local(
            Role::Service,
            fixture.cluster.port,
            fixture.name.clone(),
            root,
            secret,
        )
        .await?;
        let error = Database::connect(settings)
            .await
            .err()
            .ok_or("錯誤憑證或角色不可建立連線")?;
        let safe = format!("{error:?} {error}");
        assert!(!safe.contains(&fixture.name));
        assert!(!safe.contains("postgresql://"));
        assert!(!safe.contains(".pass"));
    }
    fs::remove_file(invalid)?;
    fixture.connect(Role::Service).await?.close().await?;
    Ok(())
}

pub(super) async fn deadlock(fixture: &Fixture<'_>) -> Result {
    let db = fixture.connect(Role::Service).await?;
    let barrier = Barrier::new(2);
    let race = async |first: i64, second: i64| {
        db.transaction(Isolation::ReadCommitted, deadline(), async |connection| {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(first)
                .execute(&mut *connection)
                .await?;
            barrier.wait().await;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(second)
                .execute(connection)
                .await?;
            Ok(())
        })
        .await
    };
    let (a, b) = tokio::join!(race(11, 12), race(12, 11));
    let deadlock = Err(Failure::Deadlock.into());
    assert!((a == Ok(()) && b == deadlock) || (b == Ok(()) && a == deadlock));
    db.close().await?;
    Ok(())
}

pub(super) async fn serialization(fixture: &Fixture<'_>) -> Result {
    let db = prepare(fixture).await?;
    let mut admin = fixture.admin().await?;
    sqlx::query("GRANT UPDATE ON ferrum_example.greetings TO ferrum_service")
        .execute(&mut admin)
        .await?;
    db.transaction(Isolation::ReadCommitted, deadline(), async |conn| {
        insert(conn, "serial", "one").await
    })
    .await?;
    let barrier = Barrier::new(2);
    let race = async || {
        db.transaction(Isolation::Serializable, deadline(), async |conn| {
            let value: String = sqlx::query_scalar(
                "SELECT message FROM ferrum_example.greetings WHERE operation_id=$1",
            )
            .bind("serial")
            .fetch_one(&mut *conn)
            .await?;
            barrier.wait().await;
            let result =
                sqlx::query("UPDATE ferrum_example.greetings SET message=$1 WHERE operation_id=$2")
                    .bind(format!("{value}-two"))
                    .bind("serial")
                    .execute(conn)
                    .await?;
            Ok(result.rows_affected())
        })
        .await
    };
    let (a, b) = tokio::join!(race(), race());
    let conflict = Err(Failure::Serialization.into());
    assert!((a == Ok(1) && b == conflict) || (b == Ok(1) && a == conflict));
    let value: String =
        sqlx::query_scalar("SELECT message FROM ferrum_example.greetings WHERE operation_id=$1")
            .bind("serial")
            .fetch_one(&mut admin)
            .await?;
    assert_eq!(value, "one-two");
    db.close().await?;
    Ok(())
}

pub(super) async fn commit(fixture: &Fixture<'_>) -> Result {
    let db = prepare(fixture).await?;
    let mut admin = fixture.admin().await?;
    sqlx::query("ALTER TABLE ferrum_example.greetings ADD CONSTRAINT unique_message UNIQUE(message) DEFERRABLE INITIALLY DEFERRED")
        .execute(&mut admin).await?;
    let duplicate = db
        .transaction(Isolation::ReadCommitted, deadline(), async |conn| {
            insert(conn, "first", "duplicate").await?;
            insert(conn, "second", "duplicate").await
        })
        .await;
    assert_eq!(duplicate, Err(Failure::Duplicate.into()));
    assert_eq!(count(&db).await?, 0);
    sqlx::query(
        "CREATE FUNCTION ferrum_example.disconnect_test() RETURNS trigger LANGUAGE plpgsql AS
        $$ BEGIN PERFORM pg_terminate_backend(pg_backend_pid()); RETURN NEW; END; $$",
    )
    .execute(&mut admin)
    .await?;
    sqlx::query("CREATE CONSTRAINT TRIGGER terminate_at_commit AFTER INSERT ON ferrum_example.greetings
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ferrum_example.disconnect_test()")
        .execute(&mut admin).await?;
    let lost = db
        .transaction(Isolation::ReadCommitted, deadline(), async |conn| {
            insert(conn, "unknown", "one").await
        })
        .await;
    assert_eq!(lost, Err(Failure::CommitUnknown.into()));
    assert_eq!(count(&db).await?, 0);
    let rollback = db
        .transaction(Isolation::ReadCommitted, deadline(), async |conn| {
            sqlx::query("SELECT pg_terminate_backend(pg_backend_pid())")
                .execute(conn)
                .await?;
            Err::<(), _>(sqlx::Error::RowNotFound)
        })
        .await;
    assert_eq!(rollback, Err(Failure::Rollback.into()));
    assert_eq!(count(&db).await?, 0);
    db.close().await?;
    Ok(())
}
