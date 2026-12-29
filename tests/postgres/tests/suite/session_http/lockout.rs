use super::{INPUT, Result, SAFE, Server};

pub(super) async fn correct_password_recovers_cooling_account(server: &Server) -> Result {
    let attacker = format!("{SAFE}X-Forwarded-For: 192.0.2.100\r\n");
    let wrong = r#"{"username":"test.identity","password":"synthetic-rejected-input"}"#;
    for _ in 0..5 {
        let response = server.request("login", "", &attacker, wrong).await?;
        response.expect_status(401);
        assert!(response.body.contains("http.unauthorized"));
    }
    let distributed = format!("{SAFE}X-Forwarded-For: 192.0.2.102\r\n");
    let response = server.request("login", "", &distributed, wrong).await?;
    response.expect_status(401);
    assert!(response.body.contains("http.unauthorized"));
    let owner = format!("{SAFE}X-Forwarded-For: 192.0.2.101\r\n");
    let valid = format!(r#"{{"username":"test.identity","password":"{INPUT}"}}"#);
    let response = server.request("login", "", &owner, &valid).await?;
    let key = response.credential()?;
    server.session("me", key).await?.expect_status(200);
    server.session("logout", key).await?.cleared();
    Ok(())
}
