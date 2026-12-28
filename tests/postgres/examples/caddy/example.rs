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
    let deadline = Instant::now() + Duration::from_secs(3);
    match event {
        "example-grant"=>grant(admin).await?,
        "example-hold"=>{
            for statement in [
                "CREATE FUNCTION ferrum_example.wait_for_confirmation() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN PERFORM pg_advisory_xact_lock(12002); RETURN NEW; END; $$",
                "CREATE CONSTRAINT TRIGGER wait_for_confirmation AFTER INSERT ON ferrum_example.greetings
                 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ferrum_example.wait_for_confirmation()",
                "SELECT pg_advisory_lock(12002)",
            ] { sqlx::query(statement).execute(&mut *admin).await?; }
        }
        "example-wait"=>{
            while !blocked(admin).await?{
                if Instant::now()>=deadline {return Err("未觀察到提交等待".into());}
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        "example-release"=>{
            assert!(blocked(admin).await?);
            let released:bool=sqlx::query_scalar("SELECT pg_advisory_unlock(12002)").fetch_one(&mut *admin).await?;
            assert!(released);
            timeout(Duration::from_secs(3),async{
                loop{
                    let count:i64=sqlx::query_scalar("SELECT count(*) FROM ferrum_example.greetings").fetch_one(&mut *admin).await?;
                    if count>=2 {return Ok::<_,sqlx::Error>(());}
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }).await??;
        }
        _=>return Err("不明的範例確認步驟".into()),
    }
    Ok(())
}

async fn grant(admin: &mut PgConnection) -> Result {
    let denied: bool = sqlx::query_scalar(
        "SELECT NOT has_schema_privilege('ferrum_service', 'ferrum_example', 'USAGE')
         AND NOT has_table_privilege('ferrum_service','ferrum_example.greetings','INSERT')
         AND NOT EXISTS (SELECT FROM ferrum_example.greetings)",
    )
    .fetch_one(&mut *admin)
    .await?;
    assert!(denied);
    for grant in [
        "GRANT USAGE ON SCHEMA ferrum_example TO ferrum_service",
        "GRANT INSERT ON ferrum_example.greetings TO ferrum_service",
    ] {
        sqlx::query(grant).execute(&mut *admin).await?;
    }
    Ok(())
}

pub(super) async fn check(admin: &mut PgConnection) -> Result {
    let exact: bool = sqlx::query_scalar(
        "SELECT NOT has_table_privilege('ferrum_service','ferrum_example.greetings',
            'SELECT,UPDATE,DELETE,TRUNCATE,TRIGGER,REFERENCES')
         AND NOT has_schema_privilege('ferrum_service', 'ferrum_example', 'CREATE')
         AND (SELECT count(*)=2 AND count(*) FILTER (WHERE message=$1)=1
                      AND count(*) FILTER (WHERE message=$2)=1 FROM ferrum_example.greetings)",
    )
    .bind(ferrum_module_example::greet("sample")?)
    .bind(ferrum_module_example::greet("pending")?)
    .fetch_one(admin)
    .await?;
    assert!(exact);
    Ok(())
}
