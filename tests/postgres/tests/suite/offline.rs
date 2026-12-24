use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use ferrum_db_postgres::Role;
use secrecy::{ExposeSecret, SecretString};

use super::{Result, fixture::Fixture};

pub(super) async fn validate(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    writer
        .migrate(&ferrum_migration::Plan::merge([
            ferrum_module_example::migrations()?,
            ferrum_module_auth::migrations()?,
        ])?)
        .await?;
    writer.close().await?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let parent = root.join("target");
    fs::create_dir_all(&parent)?;
    let scratch = parent.join(&fixture.name);
    fs::create_dir(&scratch)?;
    let outcome = compare(&root, &scratch, fixture);
    let resolved = scratch.canonicalize()?;
    if !resolved.starts_with(&root)
        || resolved.parent() != Some(parent.as_path())
        || !fixture.name.starts_with("ferrum_test_")
    {
        return Err("拒絕清理範圍以外的檔案".into());
    }
    fs::remove_dir_all(resolved)?;
    outcome
}

fn compare(root: &Path, scratch: &Path, fixture: &Fixture<'_>) -> Result {
    let cache = scratch.join("queries");
    fs::create_dir(&cache)?;
    let secret = fixture.cluster.secret("migrator.pass")?;
    let ca = fixture.cluster.directory.join("ca.crt");
    let pem = ca.to_str().ok_or("憑證路徑無效")?;
    let encoded: String = pem.bytes().map(|byte| format!("%{byte:02X}")).collect();
    let url = SecretString::from(format!(
        "postgresql://ferrum_migrator:{}@127.0.0.1:{}/{}?sslmode=verify-full&sslrootcert={encoded}",
        secret.expose_secret(),
        fixture.cluster.port,
        fixture.name
    ));
    let result = Command::new(env!("CARGO"))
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
        .env("DATABASE_URL", url.expose_secret())
        .env("SQLX_OFFLINE", "false")
        .env("SQLX_OFFLINE_DIR", &cache)
        .output()?;
    if !result.status.success() {
        return Err("無法以實際結構重新產生中繼資料，已遮蔽驅動輸出".into());
    }
    let mut checked = queries(&root.join("crates/db-postgres/.sqlx"))?;
    checked.extend(queries(&root.join("modules/auth/.sqlx"))?);
    let generated = queries(&cache)?;
    if checked.is_empty() || generated != checked {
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
