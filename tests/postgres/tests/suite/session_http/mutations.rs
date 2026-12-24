use super::*;

pub(super) async fn check(fixture: &Fixture<'_>, server: &Server) -> Result {
    let headers = format!("{SAFE}X-Forwarded-For: 192.0.2.7\r\n");
    let input = format!(r#"{{"username":"test.identity","password":"{INPUT}"}}"#);
    let login = async || server.request("login", "", &headers, &input).await;
    let first = login().await?;
    let key = first.credential()?;
    let (renew, logout) =
        tokio::try_join!(server.session("renew", key), server.session("logout", key))?;
    logout.cleared();
    server.session("me", key).await?.expect_status(401);
    if renew.status == 200 {
        server
            .session("me", renew.credential()?)
            .await?
            .expect_status(401);
    } else {
        renew.expect_status(401);
    }
    let other = login().await?;
    let current = login().await?;
    let mut admin = fixture.admin().await?;
    logout_all(&mut admin, server, current.credential()?).await?;
    server
        .session("me", other.credential()?)
        .await?
        .expect_status(401);
    let last = login().await?;
    let key = last.credential()?;
    super::super::auth::disconnect_at_commit(&mut admin).await?;
    for action in ["renew", "logout", "logout-all"] {
        let response = server.session(action, key).await?;
        response.expect_status(503);
        assert!(response.body.contains("auth.result_unknown"));
        assert!(!response.body.contains(key));
        server.session("me", key).await?.expect_status(200);
    }
    let response = login().await?;
    response.expect_status(503);
    assert!(response.body.contains("auth.result_unknown"));
    sqlx::query("DROP TRIGGER terminate_at_commit ON ferrum_auth.operations")
        .execute(&mut admin)
        .await?;
    let next = server.session("renew", key).await?;
    let fresh = next.credential()?;
    server.session("logout", key).await?.cleared();
    server.session("me", fresh).await?.expect_status(401);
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
        "POST /api/auth/logout-all HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{SAFE}Cookie: {key}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n"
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
    let renew = server.session("renew", key).await?;
    let next = renew.credential()?;
    server.session("logout-all", key).await?.expect_status(401);
    server.session("me", next).await?.expect_status(200);
    stream.write_all(b"{}").await?;
    Server::response(stream).await?.cleared();
    server.session("me", next).await?.expect_status(401);
    Ok(())
}
