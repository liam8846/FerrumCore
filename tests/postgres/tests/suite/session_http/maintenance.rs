use super::*;

pub(super) async fn check(fixture: &Fixture<'_>, mut server: Server, program: &Path) -> Result {
    let mut admin = fixture.admin().await?;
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
