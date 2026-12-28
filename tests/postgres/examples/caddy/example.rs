use super::{PgConnection, Result};
use tokio::time::{Duration, Instant, timeout};

async fn blocked(admin: &mut PgConnection) -> Result<bool> {
    let waiting = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname=current_database()
        AND usename='ferrum_service' AND pg_backend_pid()=ANY(pg_blocking_pids(pid))
        AND query='COMMIT')",
    )
    .fetch_one(admin)
    .await?;
    Ok(waiting)
}

pub(super) async fn handle(admin: &mut PgConnection, event: &str) -> Result {
    match event {
        "example-check" => check(admin).await?,
        "fixture-grant" => grant(admin).await?,
        "fixture-hold" => hold(admin).await?,
        "fixture-wait" => wait(admin).await?,
        "fixture-release" => release(admin).await?,
        _ => return Err("不明的範例確認步驟".into()),
    }
    Ok(())
}

async fn grant(admin: &mut PgConnection) -> Result {
    check(admin).await?;
    for statement in [
        "GRANT USAGE ON SCHEMA ferrum_example TO ferrum_service",
        "GRANT INSERT ON ferrum_example.greetings TO ferrum_service",
    ] {
        sqlx::query(statement).execute(&mut *admin).await?;
    }
    Ok(())
}

async fn hold(admin: &mut PgConnection) -> Result {
    for statement in [
        "CREATE FUNCTION ferrum_example.wait_for_http_confirmation() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN PERFORM pg_advisory_xact_lock(12002); RETURN NEW; END; $$",
        "CREATE CONSTRAINT TRIGGER wait_for_http_confirmation AFTER INSERT ON ferrum_example.greetings
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ferrum_example.wait_for_http_confirmation()",
        "SELECT pg_advisory_lock(12002)",
    ] {
        sqlx::query(statement).execute(&mut *admin).await?;
    }
    Ok(())
}

async fn wait(admin: &mut PgConnection) -> Result {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !blocked(admin).await? {
        if Instant::now() >= deadline {
            return Err("未觀察到測試交易等待提交".into());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Ok(())
}

async fn release(admin: &mut PgConnection) -> Result {
    if !blocked(admin).await? {
        return Err("測試交易未等待提交".into());
    }
    let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(12002)")
        .fetch_one(&mut *admin)
        .await?;
    if !released {
        return Err("測試提交鎖未由目前連線持有".into());
    }
    timeout(Duration::from_secs(3), async {
        loop {
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM ferrum_example.greetings")
                    .fetch_one(&mut *admin)
                    .await?;
            if count == 1 {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    for statement in [
        "DROP TRIGGER wait_for_http_confirmation ON ferrum_example.greetings",
        "DROP FUNCTION ferrum_example.wait_for_http_confirmation()",
        "DELETE FROM ferrum_example.greetings WHERE message='fixture'",
        "REVOKE INSERT ON ferrum_example.greetings FROM ferrum_service",
        "REVOKE USAGE ON SCHEMA ferrum_example FROM ferrum_service",
    ] {
        sqlx::query(statement).execute(&mut *admin).await?;
    }
    Ok(())
}

pub(super) async fn check(admin: &mut PgConnection) -> Result {
    let isolated: bool = sqlx::query_scalar(
        "SELECT NOT has_schema_privilege('ferrum_service', 'ferrum_example', 'USAGE')
         AND NOT has_table_privilege('ferrum_service','ferrum_example.greetings',
            'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,TRIGGER,REFERENCES')
         AND NOT has_schema_privilege('ferrum_service', 'ferrum_example', 'CREATE')
         AND NOT EXISTS (SELECT FROM ferrum_example.greetings)",
    )
    .fetch_one(admin)
    .await?;
    assert!(isolated);
    Ok(())
}
