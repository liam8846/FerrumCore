use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

#[cfg(test)]
mod tests;

const CONTAINER: &str = "ferrumcore-dev-postgres";
const IMAGE: &str = "postgres:18";
const PORT: u16 = 54329;
const DATABASE: &str = "ferrum_dev";

const HBA: &str = "local all all scram-sha-256\nhostssl all all 0.0.0.0/0 scram-sha-256\n";
const INIT_SQL: &str = "DO $roles$\nBEGIN\n    EXECUTE format('CREATE ROLE ferrum_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS PASSWORD %L', pg_read_file('/tmp/ferrum/migrator.pass'));\n    EXECUTE format('CREATE ROLE ferrum_service LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS PASSWORD %L', pg_read_file('/tmp/ferrum/service.pass'));\nEND\n$roles$;\nALTER DATABASE ferrum_dev OWNER TO ferrum_migrator;\nGRANT CONNECT ON DATABASE ferrum_dev TO ferrum_service;\n";
const BOOT_SH: &str = "set -eu\nmkdir -p /tmp/ferrum\ncp /ferrum/*.pass /ferrum/server.crt /ferrum/server.key /ferrum/pg_hba.conf /tmp/ferrum/\nchown postgres:postgres /tmp/ferrum/*\nchmod 0600 /tmp/ferrum/*.pass /tmp/ferrum/server.key\ncp /ferrum/01-init.sql /docker-entrypoint-initdb.d/01-init.sql\nexec docker-entrypoint.sh postgres -c ssl=on -c ssl_min_protocol_version=TLSv1.2 -c ssl_cert_file=/tmp/ferrum/server.crt -c ssl_key_file=/tmp/ferrum/server.key -c hba_file=/tmp/ferrum/pg_hba.conf -c max_connections=64\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Up,
    Down,
    Env,
    Status,
}

impl Action {
    fn parse(arg: Option<&str>) -> Option<Self> {
        match arg {
            Some("up") => Some(Self::Up),
            Some("down") => Some(Self::Down),
            Some("env") => Some(Self::Env),
            Some("status") => Some(Self::Status),
            _ => None,
        }
    }
}

pub(super) fn run(root: &Path, action: Option<&str>) -> io::Result<ExitCode> {
    let Some(action) = Action::parse(action) else {
        writeln!(io::stderr(), "用法 cargo xtask dev-db <up|down|env|status>")?;
        return Ok(ExitCode::from(2));
    };
    let dir = dev_dir(root)?;
    match action {
        Action::Up => up(&dir)?,
        Action::Down => down(root, &dir)?,
        Action::Env => print_env(&dir)?,
        Action::Status => status()?,
    }
    Ok(ExitCode::SUCCESS)
}

fn dev_dir(root: &Path) -> io::Result<PathBuf> {
    if !root.join("xtask/Cargo.toml").is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "無效的 FerrumCore 工作區路徑",
        ));
    }
    Ok(root.join("target").join("dev-db"))
}

fn up(dir: &Path) -> io::Result<()> {
    let _ = docker_output(["rm", "-f", CONTAINER]);
    fs::create_dir_all(dir)?;
    generate_certificates(dir)?;
    generate_passwords(dir)?;
    write_lf(dir.join("pg_hba.conf"), HBA)?;
    write_lf(dir.join("01-init.sql"), INIT_SQL)?;
    write_lf(dir.join("boot.sh"), BOOT_SH)?;
    start_container(dir)?;
    wait_ready()?;
    writeln!(io::stdout().lock(), "{}", render_env(dir))
}

fn down(root: &Path, dir: &Path) -> io::Result<()> {
    let _ = docker_output(["rm", "-f", CONTAINER]);
    safe_cleanup_dir(root, dir)?;
    writeln!(io::stdout().lock(), "已停止並清理本機開發 PostgreSQL 環境")
}

fn print_env(dir: &Path) -> io::Result<()> {
    for required in ["ca.crt", "migrator.pass", "service.pass"] {
        if !dir.join(required).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "尚未建立本機開發資料庫，請先執行 cargo xtask dev-db up",
            ));
        }
    }
    writeln!(io::stdout().lock(), "{}", render_env(dir))
}

fn status() -> io::Result<()> {
    let output = docker_output([
        "ps",
        "-a",
        "--filter",
        &format!("name=^/{CONTAINER}$"),
        "--format",
        "{{.Names}}\t{{.Status}}\t{{.Ports}}",
    ])?;
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        writeln!(io::stdout().lock(), "{CONTAINER}\t未建立")
    } else {
        writeln!(io::stdout().lock(), "{trimmed}")
    }
}

fn write_lf(path: PathBuf, content: &str) -> io::Result<()> {
    fs::write(path, content.as_bytes())
}

fn generate_passwords(dir: &Path) -> io::Result<()> {
    for name in ["admin.pass", "migrator.pass", "service.pass"] {
        let out = Command::new("openssl")
            .args(["rand", "-hex", "32"])
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other("產生本機開發密碼失敗"));
        }
        let secret = std::str::from_utf8(&out.stdout)
            .map_err(io::Error::other)?
            .trim();
        fs::write(dir.join(name), secret)?;
    }
    Ok(())
}

fn generate_certificates(dir: &Path) -> io::Result<()> {
    openssl(
        dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "rsa:3072",
            "-nodes",
            "-sha256",
            "-days",
            "30",
            "-subj",
            "/CN=FerrumCore Dev Root",
            "-keyout",
            "ca.key",
            "-out",
            "ca.crt",
        ],
    )?;
    openssl(
        dir,
        &[
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-sha256",
            "-subj",
            "/CN=localhost",
            "-keyout",
            "server.key",
            "-out",
            "server.csr",
        ],
    )?;
    write_lf(
        dir.join("server.ext"),
        "subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n",
    )?;
    openssl(
        dir,
        &[
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "30",
            "-sha256",
            "-extfile",
            "server.ext",
            "-out",
            "server.crt",
        ],
    )
}

fn openssl(dir: &Path, args: &[&str]) -> io::Result<()> {
    let status = Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("執行 openssl 失敗"));
    }
    Ok(())
}

fn start_container(dir: &Path) -> io::Result<()> {
    let mount = format!("{}:/ferrum:ro", dir.display());
    let binding = format!("127.0.0.1:{PORT}:5432");
    let status = Command::new("docker")
        .args([
            "run",
            "-d",
            "--name",
            CONTAINER,
            "-p",
            &binding,
            "-v",
            &mount,
            "-e",
            "POSTGRES_PASSWORD_FILE=/ferrum/admin.pass",
            "-e",
            &format!("POSTGRES_DB={DATABASE}"),
            IMAGE,
            "sh",
            "/ferrum/boot.sh",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("啟動本機 PostgreSQL 容器失敗"));
    }
    Ok(())
}

fn wait_ready() -> io::Result<()> {
    for _ in 0..60 {
        let ready = docker_output([
            "exec",
            CONTAINER,
            "pg_isready",
            "-U",
            "postgres",
            "-d",
            DATABASE,
        ])?;
        if ready.status.success() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(500));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "本機 PostgreSQL 容器未在期限內就緒",
    ))
}

fn docker_output<const N: usize>(args: [&str; N]) -> io::Result<std::process::Output> {
    Command::new("docker").args(args).output()
}

fn safe_cleanup_dir(root: &Path, dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let target = root.join("target").canonicalize()?;
    let resolved = dir.canonicalize()?;
    if resolved.parent() != Some(target.as_path())
        || resolved.file_name() != Some(OsStr::new("dev-db"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "拒絕清理預期目錄以外的路徑",
        ));
    }
    fs::remove_dir_all(resolved)
}

fn render_env(dir: &Path) -> String {
    let ca = dir.join("ca.crt");
    let migrator = dir.join("migrator.pass");
    let service = dir.join("service.pass");
    format!(
        "# PowerShell\n$env:FERRUM_DB_HOST = '127.0.0.1'\n$env:FERRUM_DB_PORT = '{PORT}'\n$env:FERRUM_DB_NAME = '{DATABASE}'\n$env:FERRUM_DB_CA_FILE = '{}'\n$env:FERRUM_DB_MIGRATOR_PASSWORD_FILE = '{}'\n$env:FERRUM_DB_SERVICE_PASSWORD_FILE = '{}'\n$env:FERRUM_POSTGRES = 'required'\n\n# POSIX shell\nexport FERRUM_DB_HOST='127.0.0.1'\nexport FERRUM_DB_PORT='{PORT}'\nexport FERRUM_DB_NAME='{DATABASE}'\nexport FERRUM_DB_CA_FILE='{}'\nexport FERRUM_DB_MIGRATOR_PASSWORD_FILE='{}'\nexport FERRUM_DB_SERVICE_PASSWORD_FILE='{}'\nexport FERRUM_POSTGRES='required'",
        ca.display(),
        migrator.display(),
        service.display(),
        ca.display(),
        migrator.display(),
        service.display(),
    )
}
