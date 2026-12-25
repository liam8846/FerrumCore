use super::*;

pub(super) async fn check(fixture: &Fixture<'_>, mut server: Server, program: &Path) -> Result {
    let mut admin = fixture.admin().await?;
    backlog(&mut admin, &server).await?;
    sqlx::query("SELECT pg_advisory_lock(1178949965, 2)")
        .execute(&mut admin)
        .await?;
    let metric_name = "ferrum_auth_cleanup_contended_total";
    let baseline = metric(&server.statistics().await?, metric_name)?;
    while metric(&server.statistics().await?, metric_name)? == baseline {
        sleep(Duration::from_millis(100)).await;
    }
    sqlx::query("REVOKE DELETE ON ferrum_auth.operations FROM ferrum_service")
        .execute(&mut admin)
        .await?;
    sqlx::query("SELECT pg_advisory_unlock(1178949965, 2)")
        .execute(&mut admin)
        .await?;
    let status = loop {
        if let Some(status) = server.child.try_wait()? {
            break status;
        }
        sleep(Duration::from_millis(75)).await;
    };
    assert!(!status.success());
    assert!(
        TcpStream::connect(("127.0.0.1", server.port))
            .await
            .is_err()
    );
    let logs = fs::read_to_string(&server.log)?;
    let failure = logs
        .lines()
        .position(|line| line.contains("maintenance.failed") && line.contains("auth.configuration"))
        .ok_or("未記錄清理失敗原因")?;
    let draining = logs
        .lines()
        .position(|line| line.contains("server.draining"))
        .ok_or("未排空")?;
    assert!(failure < draining);
    assert!(!logs.contains(INPUT) && !logs.contains("__Host-session"));
    drop(server);
    sqlx::query("GRANT DELETE ON ferrum_auth.operations TO ferrum_service")
        .execute(&mut admin)
        .await?;
    sqlx::query("DELETE FROM ferrum_auth.permissions WHERE permission='legacy.extra'")
        .execute(&mut admin)
        .await?;
    let restored = start(fixture, fixture.cluster.port, program).await?;
    let login = restored.sign_in().await?;
    restored
        .session("me", login.credential()?)
        .await?
        .expect_status(200);
    while metric(
        &restored.statistics().await?,
        "ferrum_auth_cleanup_last_success_timestamp_seconds",
    )? == 0
    {
        sleep(Duration::from_millis(100)).await;
    }
    eprintln!("通過清理副本略過、權限異常停機與恢復後重新啟動");
    Ok(())
}

async fn backlog(admin: &mut sqlx::PgConnection, server: &Server) -> Result {
    sqlx::query(
        "INSERT INTO ferrum_auth.operations(id,expires)
        SELECT decode(lpad(to_hex(i),32,'0'),'hex'),now()-interval '2 minutes'
        FROM generate_series(1,257) i",
    )
    .execute(admin)
    .await?;
    let mut observed = false;
    loop {
        let raw = server.statistics().await?;
        let streak = metric(&raw, "ferrum_auth_cleanup_full_streak_batches")?;
        let lag = metric(&raw, "ferrum_auth_cleanup_oldest_overdue_seconds")?;
        if streak >= 2 && lag >= 120 {
            assert!(metric(&raw, "ferrum_auth_cleanup_duration_microseconds")? > 0);
            observed = true;
        }
        if observed && streak == 0 && lag == 0 {
            eprintln!("通過積壓超期、連續滿批與清空後歸零驗證");
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
}
