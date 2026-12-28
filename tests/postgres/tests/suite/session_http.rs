use ferrum_db_postgres::Role;
use ferrum_module_auth::{
    AccountStore, AccountVersion, Argon2id, AuthError, Password, PasswordService, PostgresStore,
};
use secrecy::SecretString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio::{
    fs,
    process::{Child, Command},
};

use super::{
    Result,
    fixture::{Fixture, deadline},
};

mod confirmation;
mod destination;
mod lockout;
mod maintenance;
mod mutations;
mod readiness;
mod reload;
mod timing;

const INPUT: &str = "synthetic-credential-for-session-tests";
const HTTPS: &str = "X-Forwarded-Proto: https\r\n";
const SAFE: &str =
    "X-Forwarded-Proto: https\r\nOrigin: https://localhost\r\nX-CSRF-Protection: 1\r\n";

struct Server {
    child: Child,
    port: u16,
    metrics: std::net::SocketAddr,
    log: PathBuf,
}

impl Server {
    async fn logs(&self) -> Result<String> {
        const LIMIT: u64 = 4 * 1024 * 1024;
        let mut log = String::new();
        fs::File::open(&self.log)
            .await?
            .take(LIMIT + 1)
            .read_to_string(&mut log)
            .await?;
        if log.len() as u64 > LIMIT {
            return Err("日誌超出測試預算".into());
        }
        Ok(log)
    }

    async fn stop(mut self) -> Result {
        if self.child.try_wait()?.is_some() {
            return Err("測試服務提早退出".into());
        }
        timeout(Duration::from_secs(5), self.child.kill()).await??;
        Ok(())
    }
}

pub(super) enum Suite {
    Main,
    Compatibility,
}

async fn binary(suite: Suite) -> Result<PathBuf> {
    let (profile, directory) = if cfg!(debug_assertions) {
        ("dev", "debug")
    } else {
        ("release", "release")
    };
    let root = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).await?;
    let mut command = Command::new(env!("CARGO"));
    let target = if matches!(suite, Suite::Compatibility) {
        "target/session-compatibility"
    } else if cfg!(debug_assertions) {
        "target/session-http"
    } else {
        let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
        let flags = [flags.as_str(), "--cfg=ferrum_reload_measurement"]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join("\x1f");
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
        "target/session-measurement"
    };
    let status = command
        .current_dir(&root)
        .args([
            "build",
            "--locked",
            "--offline",
            "--profile",
            profile,
            "--target-dir",
            target,
            "-p",
            "ferrumcore-server",
            "--features",
            "auth,openapi,metrics",
        ])
        .kill_on_drop(true)
        .status()
        .await?;
    if !status.success() {
        return Err("認證測試伺服器建置失敗".into());
    }
    Ok(root
        .join(target)
        .join(directory)
        .join(format!("ferrumcore-server{}", std::env::consts::EXE_SUFFIX)))
}

async fn start(fixture: &Fixture<'_>, database_port: u16, program: &Path) -> Result<Server> {
    timeout(
        Duration::from_secs(10),
        launch(fixture, database_port, program),
    )
    .await?
}

async fn launch(fixture: &Fixture<'_>, database_port: u16, program: &Path) -> Result<Server> {
    let dir = &fixture.cluster.directory;
    let work = dir.join(format!("http-{database_port}"));
    fs::create_dir_all(work.join("config")).await?;
    let settings = format!(
        "version=1\n[http]\ncookies_enabled=true\nmax_response_bytes=4333\ntrusted_proxies=['127.0.0.1/32']\n[modules.auth]\nenabled=true\nconcurrency=2\nblocked_sha256=['{}']\n",
        "1".repeat(64)
    );
    fs::write(work.join("config/default.toml"), settings).await?;
    let log = work.join("events.log");
    let reserved = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = reserved.local_addr()?.port();
    let metrics = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await?
        .local_addr()?;
    let stderr = fs::File::create(&log).await?.into_std().await;
    let mut command = Command::new(program);
    command.current_dir(work).env_clear();
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    drop(reserved);
    let child = command
        .args(["--port", &port.to_string()])
        .env("FERRUM_POSTGRES", "required")
        .env("FERRUM_METRICS", "http")
        .env("FERRUM_METRICS_BIND", metrics.to_string())
        .env("FERRUM_DB_PORT", database_port.to_string())
        .env("FERRUM_DB_NAME", &fixture.name)
        .env("FERRUM_DB_CA_FILE", dir.join("ca.crt"))
        .env("FERRUM_DB_SERVICE_PASSWORD_FILE", dir.join("service.pass"))
        .kill_on_drop(true)
        .stderr(stderr)
        .stdout(Stdio::null())
        .spawn()?;
    let mut server = Server {
        child,
        port,
        log,
        metrics,
    };
    for _ in 0..100 {
        if let Some(status) = server.child.try_wait()? {
            let events = server.logs().await?;
            eprintln!("啟動狀態 {status}");
            for code in [
                "server.dependency",
                "server.invalid_route",
                "server.io",
                "server.argument",
                "database.failed",
                "config.",
                "db.",
                "postgres.",
                "server.ready",
                "runtime.",
                "panicked",
            ] {
                if events.contains(code) {
                    eprintln!("啟動診斷 {code}");
                }
            }
            return Err("認證服務啟動遭拒".into());
        }
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return Ok(server);
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err("認證服務啟動逾時".into())
}

struct Response {
    status: u16,
    cookie: Option<String>,
    body: String,
}

impl Response {
    #[track_caller]
    fn expect_status(&self, status: u16) {
        assert_eq!(self.status, status);
        if status >= 400 {
            assert!(self.cookie.is_none());
            assert!(self.body.contains("trace_id"));
        }
    }

    #[track_caller]
    fn credential(&self) -> Result<&str> {
        self.expect_status(200);
        let cookie = self.cookie.as_deref().ok_or("缺少 Cookie")?;
        assert!(cookie.contains("Path=/; Secure; HttpOnly; SameSite=Strict"));
        assert!(!cookie.contains("Domain="));
        let (pair, _) = cookie.split_once(';').ok_or("缺少屬性")?;
        let token = pair.strip_prefix("__Host-session=").ok_or("名稱無效")?;
        assert_eq!(token.len(), 64);
        assert!(!self.body.contains(token));
        Ok(pair)
    }

    #[track_caller]
    fn cleared(&self) {
        self.expect_status(200);
        assert!(
            self.cookie
                .as_ref()
                .is_some_and(|s| s.starts_with("__Host-session=; Max-Age=0;"))
        );
    }
}

impl Server {
    async fn request(
        &self,
        action: &str,
        key: &str,
        headers: &str,
        body: &str,
    ) -> Result<Response> {
        let method = if action == "me" { "GET" } else { "POST" };
        let cookie = if key.is_empty() {
            String::new()
        } else {
            format!("Cookie: {key}\r\n")
        };
        let message = format!(
            "{method} /api/auth/{action} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}{cookie}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await?;
        stream.write_all(message.as_bytes()).await?;
        Self::response(stream).await
    }

    async fn response(stream: TcpStream) -> Result<Response> {
        let mut raw = String::new();
        stream.take(32768).read_to_string(&mut raw).await?;
        let (head, body) = raw.split_once("\r\n\r\n").ok_or("無效 HTTP 回應")?;
        let status = head
            .split_ascii_whitespace()
            .nth(1)
            .ok_or("缺少狀態")?
            .parse()?;
        let lower = head.to_ascii_lowercase();
        assert!(lower.contains("cache-control: no-store"));
        if status >= 400 {
            assert!(lower.contains("application/problem+json"));
        }
        if status == 429 {
            assert!(lower.contains("retry-after: 1"));
        }
        let cookie = head
            .lines()
            .find_map(|s| s.strip_prefix("set-cookie: "))
            .map(str::to_owned);
        assert!(!body.contains(INPUT));
        Ok(Response {
            status,
            cookie,
            body: body.to_owned(),
        })
    }

    async fn statistics(&self) -> Result<String> {
        let mut stream = TcpStream::connect(self.metrics).await?;
        stream
            .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut raw = String::new();
        stream.take(32768).read_to_string(&mut raw).await?;
        assert!(raw.starts_with("HTTP/1.1 200"));
        Ok(raw)
    }

    async fn readiness(&self) -> Result<Response> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await?;
        stream
            .write_all(
                b"GET /health/ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            )
            .await?;
        Self::response(stream).await
    }

    async fn sign_in(&self) -> Result<Response> {
        let body = format!(r#"{{"username":"test.identity","password":"{INPUT}"}}"#);
        self.request("login", "", SAFE, &body).await
    }

    async fn session(&self, action: &str, key: &str) -> Result<Response> {
        self.session_from(action, key, SAFE).await
    }

    async fn session_from(&self, action: &str, key: &str, headers: &str) -> Result<Response> {
        let body = if action == "me" { "" } else { "{}" };
        self.request(action, key, headers, body).await
    }
}

async fn prepare_auth(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    writer.migrate(&ferrum_module_auth::migrations()?).await?;
    writer.close().await?;
    Ok(())
}

pub(super) async fn address_contract(fixture: &Fixture<'_>, suite: Suite) -> Result {
    prepare_auth(fixture).await?;
    let program = timeout(Duration::from_secs(900), binary(suite)).await??;
    timeout(
        Duration::from_secs(45),
        destination::check(fixture, &program),
    )
    .await??;
    Ok(())
}

pub(super) async fn contracts(fixture: &Fixture<'_>) -> Result {
    prepare_auth(fixture).await?;
    let db = fixture.connect(Role::Service).await?;
    let store = PostgresStore::new(&db);
    let passwords = Argon2id::new(1, vec![[1; 32]])?;
    let record = passwords
        .hash(
            Password::try_from(SecretString::from(INPUT))?,
            deadline().into_std(),
        )
        .await?;
    let name = "test.identity".parse()?;
    store.create(name, record, deadline().into_std()).await?;
    let owner = store
        .credentials(&"test.identity".parse()?, deadline().into_std())
        .await?
        .ok_or("缺少帳號")?
        .version;
    let program = timeout(Duration::from_secs(900), binary(Suite::Main)).await??;
    let server = start(fixture, fixture.cluster.port, &program).await?;
    timeout(Duration::from_secs(45), flow(&server, &store, owner)).await??;
    timeout(Duration::from_secs(30), mutations::check(fixture, &server)).await??;
    timeout(
        Duration::from_secs(50),
        confirmation::check(fixture, &program),
    )
    .await??;
    timeout(Duration::from_secs(480), timing::measure(fixture, &server)).await??;
    if !cfg!(debug_assertions) {
        timeout(Duration::from_secs(300), reload::measure(&server)).await??;
    }
    timeout(Duration::from_secs(30), recover(fixture, &server)).await??;
    timeout(
        Duration::from_secs(30),
        maintenance::check(fixture, server, &program),
    )
    .await??;
    db.close().await?;
    Ok(())
}

async fn flow(server: &Server, store: &PostgresStore<'_>, owner: AccountVersion) -> Result {
    lockout::correct_password_recovers_cooling_account(server).await?;
    boundary(server).await?;
    let response = server.sign_in().await?;
    let first = response.credential()?;
    assert!(
        response
            .cookie
            .as_deref()
            .is_some_and(|c| c.contains("Max-Age=43200;"))
    );
    server.session("me", first).await?.expect_status(200);
    let (a, b) = tokio::try_join!(
        server.session("renew", first),
        server.session("renew", first)
    )?;
    let (winner, loser) = if a.status == 200 { (a, b) } else { (b, a) };
    loser.expect_status(401);
    let next = winner.credential()?;
    assert!(first != next);
    server.session("me", first).await?.expect_status(401);
    server.session("me", next).await?.expect_status(200);
    server
        .request("logout", next, HTTPS, "{}")
        .await?
        .expect_status(403);
    server.session("logout", next).await?.cleared();
    server.session("me", next).await?.expect_status(401);
    server.session("logout", next).await?.cleared();
    permissions(server, store, owner).await?;
    let log = server.logs().await?;
    assert!(log.contains("server.ready"));
    for secret in [INPUT, "test.identity", "__Host-session", first, next] {
        assert!(!log.contains(secret));
    }
    Ok(())
}

async fn boundary(server: &Server) -> Result {
    for headers in [
        HTTPS,
        "Origin: https://localhost\r\nX-CSRF-Protection: 1\r\n",
        "X-Forwarded-Proto: https\r\nX-CSRF-Protection: 1\r\n",
        "X-Forwarded-Proto: https\r\nOrigin: https://foreign.invalid\r\nX-CSRF-Protection: 1\r\n",
    ] {
        server
            .request("login", "", headers, "{}")
            .await?
            .expect_status(403);
    }
    server.session("logout", "").await?.cleared();
    server.session("me", "").await?.expect_status(401);
    server.session("logout-all", "").await?.expect_status(401);
    let isolated = format!("{SAFE}X-Forwarded-For: 192.0.2.5\r\n");
    let limited = format!("{SAFE}X-Forwarded-For: 192.0.2.6\r\n");
    for status in [401, 401, 401, 401, 401, 429] {
        server
            .request(
                "login",
                "",
                &limited,
                r#"{"username":"!","password":"invalid"}"#,
            )
            .await?
            .expect_status(status);
    }
    for name in ["missing", "test.identity"] {
        let body = format!(r#"{{"username":"{name}","password":"wrong"}}"#);
        server
            .request("login", "", &isolated, &body)
            .await?
            .expect_status(401);
    }
    Ok(())
}

async fn permissions(server: &Server, store: &PostgresStore<'_>, owner: AccountVersion) -> Result {
    let maximum = (0..64)
        .map(|n| format!("s{n:063}").parse())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    store
        .replace_permissions(owner, &maximum, deadline().into_std())
        .await?;
    let updated = store
        .credentials(&"test.identity".parse()?, deadline().into_std())
        .await?
        .ok_or("缺少更新後的帳號")?
        .version;
    let input = format!(r#"{{"username":"test.identity","password":"{INPUT}"}}"#);
    let signed = server
        .request(
            "login",
            "",
            &format!("{SAFE}X-Forwarded-For: 192.0.2.8\r\n"),
            &input,
        )
        .await?;
    let identity = server.session("me", signed.credential()?).await?;
    identity.expect_status(200);
    for scope in &maximum {
        assert!(identity.body.contains(scope.as_str()));
    }
    permissions_after_maximum(server, store, updated).await
}

async fn permissions_after_maximum(
    server: &Server,
    store: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    let before = server.sign_in().await?;
    let key = before.credential()?;
    let mut scopes = vec!["report.read".parse()?];
    for index in 1..=64 {
        scopes.push(format!("scope.{index}").parse()?);
    }
    assert!(matches!(
        store
            .replace_permissions(owner, &scopes, deadline().into_std())
            .await,
        Err(AuthError::InvalidRecord)
    ));
    server.session("me", key).await?.expect_status(200);
    scopes.pop();
    store
        .replace_permissions(owner, &scopes, deadline().into_std())
        .await?;
    server.session("me", key).await?.expect_status(401);
    let left = server.sign_in().await?;
    let right = server.sign_in().await?;
    let one = left.credential()?;
    let two = right.credential()?;
    let me = server.session("me", one).await?;
    me.expect_status(200);
    assert!(me.body.contains("report.read") && !me.body.contains("test.identity"));
    assert_eq!(me.body.matches("scope.").count(), 63);
    server.session("logout-all", one).await?.cleared();
    server.session("me", two).await?.expect_status(401);
    Ok(())
}

fn metric(raw: &str, name: &str) -> Result<u64> {
    let value = raw
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .ok_or("缺少監控指標")?;
    Ok(value.parse()?)
}

async fn check_outage_metrics(server: &Server, key: &str, previous: u64) -> Result {
    loop {
        let deferred = server.statistics().await?;
        assert!(metric(&deferred, "ferrum_auth_login_per_ip_total")? > 0);
        assert!(metric(&deferred, "ferrum_http_rate_limit_sources")? > 0);
        assert_eq!(metric(&deferred, "ferrum_auth_cleanup_failures_total")?, 0);
        for secret in [key, INPUT, "192.0.2.", "test.identity", "__Host-session"] {
            assert!(!deferred.contains(secret));
        }
        if metric(&deferred, "ferrum_auth_cleanup_deferred_total")? > previous {
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn recover(fixture: &Fixture<'_>, server: &Server) -> Result {
    let mut admin = fixture.admin().await?;
    let ready = server.readiness().await?;
    ready.expect_status(200);
    let session = server.sign_in().await?;
    let key = session.credential()?;
    server.session("me", key).await?.expect_status(200);
    let initial = server.statistics().await?;
    assert!(metric(&initial, "ferrum_auth_login_per_ip_total")? > 0);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "REVOKE CONNECT ON DATABASE {} FROM ferrum_service",
        fixture.name
    )))
    .execute(&mut admin)
    .await?;
    sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname=current_database() AND usename='ferrum_service'")
        .execute(&mut admin).await?;
    let previous = metric(&initial, "ferrum_auth_cleanup_deferred_total")?;
    let cleanup = async {
        timeout(
            Duration::from_secs(4),
            check_outage_metrics(server, key, previous),
        )
        .await?
    };
    let ((denied, outage), ()) =
        tokio::try_join!(readiness::wait(|| server.readiness(), 503), cleanup)?;
    server.session("me", key).await?.expect_status(503);
    sqlx::query("INSERT INTO ferrum_auth.operations(id,expires) VALUES ($1,now())")
        .bind([0_u8; 16].as_slice())
        .execute(&mut admin)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "GRANT CONNECT ON DATABASE {} TO ferrum_service",
        fixture.name
    )))
    .execute(&mut admin)
    .await?;
    while sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM ferrum_auth.operations WHERE id=$1)",
    )
    .bind([0_u8; 16].as_slice())
    .fetch_one(&mut admin)
    .await?
    {
        sleep(Duration::from_millis(200)).await;
    }
    let (restored_status, recovery) = readiness::wait(|| server.readiness(), 200).await?;
    server.session("me", key).await?.expect_status(200);
    let restored = server.statistics().await?;
    assert!(metric(&restored, "ferrum_auth_cleanup_deleted_total")? > 0);
    assert!(
        metric(
            &restored,
            "ferrum_auth_cleanup_last_success_timestamp_seconds"
        )? > 0
    );
    assert_eq!(metric(&restored, "ferrum_auth_cleanup_backoff_seconds")?, 0);
    sqlx::query("INSERT INTO ferrum_auth.permissions(account_id,permission) SELECT id,'legacy.extra' FROM ferrum_auth.accounts")
        .execute(&mut admin).await?;
    server.session("me", key).await?.expect_status(401);
    eprintln!(
        "session_http.readiness {} {denied} {restored_status} outage_probe_ms={} recovery_probe_ms={}",
        ready.status,
        outage.as_millis(),
        recovery.as_millis()
    );
    Ok(())
}
