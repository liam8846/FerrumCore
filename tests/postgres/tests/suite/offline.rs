use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::{Instant, timeout_at};

use ferrum_db_postgres::Role;
use secrecy::{ExposeSecret, SecretString};

use super::{
    Result,
    fixture::{Fixture, blocking},
};

pub(super) async fn validate(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    writer
        .migrate(&ferrum_migration::Plan::merge([
            ferrum_module_example::migrations()?,
            ferrum_module_auth::migrations()?,
        ])?)
        .await?;
    writer.close().await?;
    let end = Instant::now() + Duration::from_secs(600);
    let cluster = fixture.cluster.clone();
    let name = fixture.name.clone();
    let (root, secret) = blocking(end, "讀取隔離環境失敗", move || {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        Ok((root, cluster.secret("migrator.pass", end)?))
    })
    .await?;
    let parent = root.join("target");
    let scratch = parent.join(&name);
    let cache = scratch.join("queries");
    timeout_at(end, tokio::fs::create_dir_all(&parent)).await??;
    timeout_at(end, tokio::fs::create_dir(&scratch)).await??;
    let result = timeout_at(
        end - Duration::from_secs(5),
        compare(&root, &scratch, &cache, fixture, secret, end),
    )
    .await;
    blocking(end, "清理隔離產物失敗", move || {
        let resolved = scratch.canonicalize()?;
        if !resolved.starts_with(&root)
            || resolved.parent() != Some(parent.as_path())
            || resolved != scratch
            || !name.starts_with("ferrum_test_")
        {
            return Err("拒絕清理範圍以外的檔案".into());
        }
        fs::remove_dir_all(resolved)?;
        Ok(())
    })
    .await?;
    result?
}

async fn compare(
    root: &Path,
    scratch: &Path,
    cache: &Path,
    fixture: &Fixture<'_>,
    secret: SecretString,
    end: Instant,
) -> Result {
    tokio::fs::create_dir(cache).await?;
    let ca = fixture.cluster.directory.join("ca.crt");
    let pem = ca.to_str().ok_or("憑證路徑無效")?;
    let encoded: String = pem.bytes().map(|byte| format!("%{byte:02X}")).collect();
    let url = SecretString::from(format!(
        "postgresql://ferrum_migrator:{}@127.0.0.1:{}/{}?sslmode=verify-full&sslrootcert={encoded}",
        secret.expose_secret(),
        fixture.cluster.port,
        fixture.name
    ));
    let intermediates = scratch.join("intermediates");
    let mut child = Command::new(env!("CARGO"))
        .current_dir(root)
        .args([
            "check",
            "--locked",
            "--offline",
            "-p",
            "ferrumcore-module-auth",
            "--features",
            "postgres",
        ])
        .env("CARGO_TARGET_DIR", scratch.join("build"))
        .env("CARGO_BUILD_BUILD_DIR", &intermediates)
        .env("DATABASE_URL", url.expose_secret())
        .env("SQLX_OFFLINE", "false")
        .env("SQLX_OFFLINE_DIR", cache)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let Ok(result) = timeout_at(end - Duration::from_secs(10), child.wait()).await else {
        child.kill().await?;
        return Err("產生離線中繼資料逾時".into());
    };
    if !result?.success() {
        return Err("無法以實際結構重新產生中繼資料，已遮蔽驅動輸出".into());
    }
    let (root, cache) = (root.to_owned(), cache.to_owned());
    let matches = blocking(
        end - Duration::from_secs(5),
        "離線中繼資料讀取失敗",
        move || {
            if !intermediates.is_dir() {
                return Err("離線驗證未使用本輪專屬的編譯中間目錄".into());
            }
            let mut checked = queries(&root.join("crates/db-postgres/.sqlx"))?;
            for (name, bytes) in queries(&root.join("modules/auth/.sqlx"))? {
                if checked.insert(name, bytes).is_some() {
                    return Err("重複的查詢識別碼".into());
                }
            }
            let generated = queries(&cache)?;
            let matches = !checked.is_empty() && checked == generated;
            eprintln!(
                "schema.queries checked={} generated={} identical={matches}",
                checked.len(),
                generated.len()
            );
            Ok(matches)
        },
    )
    .await?;
    if !matches {
        return Err("SQLx 離線中繼資料缺漏、多餘或過期".into());
    }
    Ok(())
}

fn queries(path: &Path) -> Result<BTreeMap<OsString, Vec<u8>>> {
    let mut queries = BTreeMap::new();
    for file in fs::read_dir(path)? {
        let entry = file?;
        if !entry.file_type()?.is_file()
            || !entry.file_name().to_string_lossy().starts_with("query-")
            || entry.path().extension().is_none_or(|ext| ext != "json")
        {
            return Err("離線目錄包含未核准的檔案".into());
        }
        queries.insert(entry.file_name(), fs::read(entry.path())?);
    }
    Ok(queries)
}
