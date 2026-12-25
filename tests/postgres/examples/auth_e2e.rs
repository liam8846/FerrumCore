//! 僅操作臨時 TLS 叢集的 Caddy 認證端對端測試。
#![forbid(unsafe_code)]
#[path = "../tests/suite/container.rs"]
mod container;
#[path = "../tests/suite/fixture.rs"]
mod fixture;
use ferrum_db_postgres::Role;
use ferrum_module_auth::{AccountStore, Argon2id, Password, PasswordService, PostgresStore};
use fixture::{Fixture, deadline};
use secrecy::{ExposeSecret, SecretString};
use sqlx::{AssertSqlSafe, PgConnection};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    time::Duration,
};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main]
async fn main() -> Result {
    let resource = container::Resource::start().await?;
    let result = resource.cluster().run("auth_e2e", exercise).await;
    resource.stop().await?;
    result
}

async fn exercise(f: &Fixture<'_>) -> Result {
    let plan = ferrum_module_auth::migrations()?;
    let writer = f.connect(Role::Migrator).await?;
    assert_eq!(writer.migrate(&plan).await?, 15);
    writer.close().await?;
    let db = f.connect(Role::Service).await?;
    db.compatible(&plan).await?;
    let store = PostgresStore::new(&db);
    let password = Command::new("openssl")
        .args(["rand", "-hex", "24"])
        .output()?;
    if !password.status.success() {
        return Err("無法建立測試登入密碼".into());
    }
    let password = SecretString::from(std::str::from_utf8(&password.stdout)?.trim());
    let passwords = Argon2id::new(1, vec![[1; 32]])?;
    let record = passwords
        .hash(Password::try_from(password.clone())?, deadline().into_std())
        .await?;
    let name: ferrum_module_auth::LoginName = "drill.user".parse()?;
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
    let db = f.connect(Role::Service).await?;
    db.compatible(&plan).await?;
    db.close().await?;
    Ok(())
}

async fn client(f: &Fixture<'_>, password: &SecretString) -> Result {
    let directory = &f.cluster.directory;
    let work = directory.join("auth-e2e");
    fs::create_dir(&work)?;
    let mut admin = f.admin().await?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let mut child = Command::new("node")
        .current_dir(root)
        .arg("tests/postgres/examples/auth_e2e.cjs")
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
    let result = async {
        child
            .stdin
            .take()
            .ok_or("登入測試管線不可用")?
            .write_all(password.expose_secret().as_bytes())?;
        monitor(&mut child, &mut admin, &work, &f.name).await
    }
    .await;
    if result.is_err() && child.try_wait()?.is_none() {
        let _ = fs::write(work.join("abort"), []);
        for _ in 0..50 {
            if child.try_wait()?.is_some() {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        child.kill()?;
        child.wait()?;
    }
    result
}

async fn monitor(
    child: &mut std::process::Child,
    admin: &mut PgConnection,
    work: &std::path::Path,
    name: &str,
) -> Result {
    let mut before = None;
    let limit = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err("演練未完成".into());
            }
            break;
        }
        if tokio::time::Instant::now() > limit {
            return Err("演練逾時".into());
        }
        for op in [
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
            if path.exists() {
                match op {
                    "baseline" => {
                        assert!(before.is_none());
                        before = Some(session_counts(admin).await?);
                    }
                    "lost-login" | "lost-renew" | "lost-logout" | "lost-all" => {
                        let (operations, active) = before.take().ok_or("缺少回應中斷前的基準")?;
                        let remaining = match op {
                            "lost-login" => active + 1,
                            "lost-renew" => active,
                            "lost-logout" => active - 1,
                            _ => 0,
                        };
                        assert_eq!(session_counts(admin).await?, (operations + 1, remaining));
                    }
                    _ => change(admin, op, name).await?,
                }
                fs::remove_file(path)?;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

async fn session_counts(conn: &mut PgConnection) -> Result<(i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM ferrum_auth.operations),
                (SELECT count(*) FROM ferrum_auth.sessions WHERE revoked IS NULL
                 AND cleanup_at > (extract(epoch FROM clock_timestamp())*1000000)::bigint)",
    )
    .fetch_one(conn)
    .await?)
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
