use super::*;

const SESSION_SOURCE: &str = "X-Forwarded-For: 192.0.2.9\r\n";

async fn session(server: &Server, action: &str, key: &str) -> Result<Response> {
    server
        .session_from(action, key, &format!("{SAFE}{SESSION_SOURCE}"))
        .await
}

pub(super) async fn check(fixture: &Fixture<'_>, server: &Server) -> Result {
    let initial = metric(
        &server.statistics().await?,
        "ferrum_http_rate_limit_sources",
    )?;
    let headers = format!("{SAFE}X-Forwarded-For: 192.0.2.7\r\n");
    let input = format!(r#"{{"username":"test.identity","password":"{INPUT}"}}"#);
    let login = async || server.request("login", "", &headers, &input).await;
    let first = login().await?;
    let key = first.credential()?;
    race_renew_and_logout(server, key).await?;
    let other = login().await?;
    let current = login().await?;
    let mut admin = fixture.admin().await?;
    logout_all(&mut admin, server, current.credential()?).await?;
    session(server, "me", other.credential()?)
        .await?
        .expect_status(401);
    let last = login().await?;
    let key = last.credential()?;
    super::super::auth::disconnect_at_commit(&mut admin).await?;
    for action in ["renew", "logout", "logout-all"] {
        let response = session(server, action, key).await?;
        response.expect_status(503);
        assert!(response.body.contains("auth.result_unknown"));
        assert!(!response.body.contains(key));
        session(server, "me", key).await?.expect_status(200);
    }
    let response = login().await?;
    response.expect_status(503);
    assert!(response.body.contains("auth.result_unknown"));
    sqlx::query("DROP TRIGGER terminate_at_commit ON ferrum_auth.operations")
        .execute(&mut admin)
        .await?;
    let next = session(server, "renew", key).await?;
    let fresh = next.credential()?;
    session(server, "logout", key).await?.cleared();
    session(server, "me", fresh).await?.expect_status(401);
    check_limits(&server.statistics().await?, initial)
}

async fn race_renew_and_logout(server: &Server, key: &str) -> Result {
    let (renew, logout) = tokio::try_join!(
        session(server, "renew", key),
        session(server, "logout", key)
    )?;
    logout.cleared();
    session(server, "me", key).await?.expect_status(401);
    if renew.status == 200 {
        session(server, "me", renew.credential()?)
            .await?
            .expect_status(401);
    } else {
        renew.expect_status(401);
    }
    Ok(())
}

fn check_limits(metrics: &str, initial: u64) -> Result {
    let added = metric(metrics, "ferrum_http_rate_limit_sources")?
        .checked_sub(initial)
        .ok_or("來源桶數下降")?;
    let per_ip = metric(metrics, "ferrum_http_rate_limit_per_ip_total")?;
    let global = metric(metrics, "ferrum_http_rate_limit_global_total")?;
    let login_denied = metric(metrics, "ferrum_auth_login_per_ip_total")?;
    assert_eq!((added, per_ip, global, login_denied), (2, 0, 0, 1));
    eprintln!(
        "session_http.mutations sources_added={added} per_ip={per_ip} global={global} login_denied={login_denied}"
    );
    Ok(())
}

async fn logout_all(admin: &mut sqlx::PgConnection, server: &Server, key: &str) -> Result {
    let id = sqlx::query_scalar::<_, i64>(
        "UPDATE ferrum_auth.sessions SET created=created-61000000,last_used=last_used-61000000
         WHERE id=(SELECT max(id) FROM ferrum_auth.sessions) RETURNING id",
    )
    .fetch_one(&mut *admin)
    .await?;
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).await?;
    let head = format!(
        "POST /api/auth/logout-all HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{SAFE}{SESSION_SOURCE}Cookie: {key}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await?;
    while !sqlx::query_scalar::<_, bool>(
        "SELECT last_used-created >= 60000000 FROM ferrum_auth.sessions WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut *admin)
    .await?
    {
        sleep(Duration::from_millis(5)).await;
    }
    let renew = session(server, "renew", key).await?;
    let next = renew.credential()?;
    session(server, "logout-all", key).await?.expect_status(401);
    session(server, "me", next).await?.expect_status(200);
    stream.write_all(b"{}").await?;
    Server::response(stream).await?.cleared();
    session(server, "me", next).await?.expect_status(401);
    Ok(())
}
