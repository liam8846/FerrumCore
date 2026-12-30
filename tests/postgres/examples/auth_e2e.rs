//! 僅操作臨時 TLS 叢集的 Caddy 認證端對端測試。
#![forbid(unsafe_code)]
#[path = "../tests/suite/container.rs"]
mod container;
#[path = "caddy/example.rs"]
mod example;
#[path = "../tests/suite/fixture.rs"]
mod fixture;
#[path = "caddy/linux.rs"]
mod linux;
#[path = "caddy/snapshot.rs"]
mod snapshot;
use ferrum_db_postgres::Role;
use ferrum_module_auth::{AccountStore, Argon2id, Password, PasswordService, PostgresStore};
use fixture::{Fixture, deadline};
use secrecy::{ExposeSecret, SecretString};
use sqlx::{AssertSqlSafe, PgConnection};
use std::{process::Stdio, time::Duration};
use tokio::{
    fs,
    io::AsyncWriteExt,
    process::{Child, Command},
    time::timeout,
};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main]
async fn main() -> Result {
    match std::env::args().nth(1).as_deref() {
        Some("--postgres-linux") => return linux::exercise(false).await,
        Some("--auth-linux") => return linux::exercise(true).await,
        _ => {}
    }
    let resource = container::Resource::start().await?;
    let result = resource.cluster().run("auth_e2e", exercise).await;
    resource.stop().await?;
    result
}

async fn exercise(f: &Fixture<'_>) -> Result {
    let auth = ferrum_module_auth::migrations()?;
    let (plan, expected) = if std::env::args().nth(1).as_deref() == Some("--stack") {
        (
            ferrum_migration::Plan::merge([auth, ferrum_module_example::migrations()?])?,
            20,
        )
    } else {
        (auth, 18)
    };
    let writer = f.connect(Role::Migrator).await?;
    assert_eq!(writer.migrate(&plan).await?, expected);
    writer.close().await?;
    let db = f.connect(Role::Service).await?;
    db.compatible(&plan).await?;
    let store = PostgresStore::new(&db);
    let password = container::password(24).await?;
    let passwords = Argon2id::new(1, vec![[1; 32]])?;
    let record = passwords
        .hash(Password::try_from(password.clone())?, deadline().into_std())
        .await?;
    let name: ferrum_module_auth::LoginName = "drill.user".parse()?;
    store
        .create(
            "drill.control".parse()?,
            record.clone(),
            deadline().into_std(),
        )
        .await?;
    store
        .create(name.clone(), record, deadline().into_std())
        .await?;
    let owner = store
        .credentials(&name, deadline().into_std())
        .await?
        .ok_or("缺少測試帳號")?
        .version;
    store
        .replace_permissions(owner, &["report.read".parse()?], deadline().into_std())
        .await?;
    db.close().await?;
    client(f, &password).await?;
    if std::env::args().nth(1).as_deref() == Some("--stack") {
        example::check(&mut f.admin().await?).await?;
    }
    let db = f.connect(Role::Service).await?;
    db.compatible(&plan).await?;
    db.close().await?;
    Ok(())
}

async fn client(f: &Fixture<'_>, password: &SecretString) -> Result {
    let directory = &f.cluster.directory;
    let work = directory.join("auth-e2e");
    timeout(Duration::from_secs(5), fs::create_dir(&work)).await??;
    let mut admin = f.admin().await?;
    let root = timeout(
        Duration::from_secs(5),
        fs::canonicalize(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")),
    )
    .await??;
    let mut command = Command::new("node");
    if std::env::args().nth(1).as_deref() == Some("--stack") {
        command.env("DRILL_POSTGRES_ID", &f.cluster.container).env(
            "DRILL_ARTIFACTS",
            std::env::args_os().nth(2).ok_or("缺少隔離測試產物")?,
        );
    }
    let mut child = command
        .current_dir(root)
        .arg(match std::env::args().nth(1).as_deref() {
            None => "tests/postgres/examples/auth_e2e.cjs",
            Some("--jwt") => "tests/postgres/examples/jwt_http.cjs",
            Some("--stack") => ".github/scripts/stack-host.cjs",
            Some("--redis") => "tests/postgres/examples/redis_http.cjs",
            _ => return Err("未知的驗證模式".into()),
        })
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .env("DRILL_WORK", &work)
        .env("FERRUM_DB_NAME", &f.name)
        .env("FERRUM_DB_PORT", f.cluster.port.to_string())
        .env(
            "FERRUM_DB_SERVICE_PASSWORD_FILE",
            directory.join("service.pass"),
        )
        .env("FERRUM_DB_CA_FILE", directory.join("ca.crt"))
        .spawn()?;
    let result = timeout(Duration::from_secs(300), async {
        child
            .stdin
            .take()
            .ok_or("登入測試管線不可用")?
            .write_all(password.expose_secret().as_bytes())
            .await?;
        monitor(&mut child, &mut admin, &work, &f.name).await
    })
    .await
    .map_err(Into::into)
    .and_then(|value| value);
    if result.is_err() && child.try_wait()?.is_none() {
        timeout(Duration::from_secs(5), fs::write(work.join("abort"), [])).await??;
        match timeout(Duration::from_secs(5), child.wait()).await {
            Ok(status) => {
                status?;
            }
            Err(_) => timeout(Duration::from_secs(5), child.kill()).await??,
        }
    }
    result
}

async fn monitor(
    child: &mut Child,
    admin: &mut PgConnection,
    work: &std::path::Path,
    name: &str,
) -> Result {
    let mut before = None;
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err("演練未完成".into());
            }
            break;
        }
        for op in [
            "example-check",
            "fixture-grant",
            "fixture-hold",
            "fixture-wait",
            "fixture-release",
            "publish",
            "baseline",
            "lost-login",
            "lost-renew",
            "lost-logout",
            "lost-all",
            "deny",
            "allow",
            "outage",
            "recover",
            "hold",
            "waiting",
            "release",
        ] {
            let path = work.join(op);
            if fs::try_exists(&path).await? {
                match op {
                    event
                        if (event.starts_with("example-") || event.starts_with("fixture-"))
                            && std::env::args().nth(1).as_deref() == Some("--stack") =>
                    {
                        example::handle(admin, event).await?;
                    }
                    "publish" if std::env::args().nth(1).is_none() => {
                        let dir = work.join("config");
                        timeout(
                            Duration::from_secs(4),
                            fs::rename(dir.join("default.next"), dir.join("default.toml")),
                        )
                        .await
                        .map_err(|_| "測試設定發布結果未明，禁止重送")??;
                    }
                    "baseline" => {
                        assert!(before.is_none());
                        before = Some(snapshot::read(admin).await?);
                    }
                    "lost-login" | "lost-renew" | "lost-logout" | "lost-all" => {
                        let initial = before.take().ok_or("缺少回應中斷前的基準")?;
                        snapshot::check(admin, initial, op).await?;
                    }
                    _ => change(admin, op, name).await?,
                }
                fs::remove_file(path).await?;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

async fn change(conn: &mut PgConnection, op: &str, name: &str) -> Result {
    match op {
        "hold" => {
            sqlx::query("BEGIN").execute(&mut *conn).await?;
            sqlx::query("LOCK TABLE ferrum_auth.permissions IN ACCESS EXCLUSIVE MODE")
                .execute(conn)
                .await?;
        }
        "waiting" => {
            let start = tokio::time::Instant::now();
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_locks
                WHERE relation='ferrum_auth.permissions'::regclass AND NOT granted)",
            )
            .fetch_one(&mut *conn)
            .await?
            {
                if start.elapsed() > Duration::from_secs(3) {
                    return Err("查無待排空請求".into());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        "release" => {
            sqlx::query("ROLLBACK").execute(conn).await?;
        }
        "deny" => {
            sqlx::query("REVOKE SELECT ON ferrum_auth.permissions FROM ferrum_service")
                .execute(conn)
                .await?;
        }
        "allow" => {
            sqlx::query("GRANT SELECT ON ferrum_auth.permissions TO ferrum_service")
                .execute(conn)
                .await?;
        }
        "outage" => {
            sqlx::query(AssertSqlSafe(format!(
                "REVOKE CONNECT ON DATABASE {name} FROM ferrum_service"
            )))
            .execute(&mut *conn)
            .await?;
            sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname=current_database() AND usename='ferrum_service'").execute(conn).await?;
        }
        "recover" => {
            sqlx::query(AssertSqlSafe(format!(
                "GRANT CONNECT ON DATABASE {name} TO ferrum_service"
            )))
            .execute(conn)
            .await?;
        }
        _ => return Err("未核准操作".into()),
    }
    Ok(())
}
