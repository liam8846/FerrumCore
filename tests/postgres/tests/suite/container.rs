use secrecy::{ExposeSecret, ExposeSecretMut, SecretSlice, SecretString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

use testcontainers::{
    ContainerAsync, GenericImage, ImageExt,
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
};

use super::{
    Result,
    fixture::{Cluster, blocking, deadline},
};

const IMAGE: &str = "18.7@sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328";
pub(super) const COMPATIBILITY: [(&str, i32); 2] = [
    (
        "16.16@sha256:8c56a5f8982cf54400049fdfa1887ac6c3894f9a3c2e1c96646a69a7b9751084",
        160016,
    ),
    (
        "17.12@sha256:00bac32e99d4924150fa2a55aa5ae7ef0cea493b04f9484af55219ca20152a57",
        170012,
    ),
];
const OWNER: &str = "fixture_container";
const BOOT: &str = r#"chown postgres:postgres /tmp/*.pass /tmp/server.key
chmod 0600 /tmp/*.pass /tmp/server.key
exec docker-entrypoint.sh postgres -c listen_addresses=0.0.0.0 -c ssl=on -c ssl_min_protocol_version=TLSv1.2 \
-c ssl_cert_file=/tmp/server.crt -c ssl_key_file=/tmp/server.key \
-c hba_file=/tmp/test_hba.conf -c max_connections=32"#;
const HBA: &str = "local all all scram-sha-256\nhostssl all all 0.0.0.0/0 scram-sha-256\n";
const INIT: &str = r#"DO $roles$
BEGIN
    EXECUTE format('CREATE ROLE ferrum_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS PASSWORD %L',pg_read_file('/tmp/migrator.pass'));
    EXECUTE format('CREATE ROLE ferrum_service LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOBYPASSRLS PASSWORD %L',pg_read_file('/tmp/service.pass'));
END
$roles$;"#;

struct Keys(PathBuf);

impl Keys {
    fn directory() -> Result<Self> {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let parent = std::env::temp_dir().canonicalize()?;
        let path = parent.join(format!("ferrum-sandbox-{seed}"));
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
        builder.create(&path)?;
        Ok(Self(path))
    }

    async fn create() -> Result<Self> {
        let keys = blocking(deadline(), "無法建立隔離目錄", Self::directory).await?;
        keys.certificates().await?;
        for name in ["fixture.pass", "service.pass", "migrator.pass"] {
            let secret = password(32).await?;
            tokio::fs::write(keys.0.join(name), secret.expose_secret().as_bytes()).await?;
        }
        Ok(keys)
    }

    async fn certificates(&self) -> Result {
        openssl(
            &self.0,
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:3072",
                "-nodes",
                "-sha256",
                "-days",
                "1",
                "-subj",
                "/CN=Ferrum test root",
                "-keyout",
                "ca.key",
                "-out",
                "ca.crt",
            ],
        )
        .await?;
        openssl(
            &self.0,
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
        )
        .await?;
        tokio::fs::write(
            self.0.join("server.ext"),
            "subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n",
        ).await?;
        openssl(
            &self.0,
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
                "1",
                "-sha256",
                "-extfile",
                "server.ext",
                "-out",
                "server.crt",
            ],
        )
        .await
    }

    fn clean(&self) -> std::io::Result<()> {
        let parent = std::env::temp_dir().canonicalize()?;
        let path = self.0.canonicalize()?;
        if path != self.0
            || path.parent() != Some(parent.as_path())
            || !path
                .file_name()
                .is_some_and(|p| p.to_string_lossy().starts_with("ferrum-sandbox-"))
        {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        fs::remove_dir_all(path)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = self.clean();
        }
    }
}

pub(super) async fn password(size: u8) -> Result<SecretString> {
    if !matches!(size, 24 | 32) {
        return Err("不支援的測試密碼長度".into());
    }
    timeout(Duration::from_secs(5), async {
        let mut child = Command::new("openssl")
            .args(["rand", "-hex", &size.to_string()])
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut out = child.stdout.take().ok_or("缺少測試密碼管線")?;
        let mut bytes = SecretSlice::from(vec![0u8; usize::from(size) * 2]);
        out.read_exact(bytes.expose_secret_mut()).await?;
        let mut tail = Vec::new();
        out.take(3).read_to_end(&mut tail).await?;
        if !matches!(tail.as_slice(), b"\n" | b"\r\n")
            || !bytes.expose_secret().iter().all(u8::is_ascii_hexdigit)
            || !child.wait().await?.success()
        {
            return Err("產生臨時密碼失敗".into());
        }
        Ok(SecretString::from(std::str::from_utf8(
            bytes.expose_secret(),
        )?))
    })
    .await?
}

async fn openssl(path: &Path, args: &[&str]) -> Result {
    let status = Command::new("openssl")
        .current_dir(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await?;
    if !status.success() {
        return Err("產生臨時憑證失敗".into());
    }
    Ok(())
}

pub(super) struct Resource {
    keys: Keys,
    server: ContainerAsync<GenericImage>,
    port: u16,
    version: i32,
}

impl Resource {
    pub(super) async fn start() -> Result<Self> {
        Self::start_with(IMAGE, 180007).await
    }

    pub(super) async fn start_with(image: &'static str, version: i32) -> Result<Self> {
        let keys = timeout(Duration::from_secs(30), Keys::create()).await??;
        let mut request = GenericImage::new("postgres", image)
            .with_entrypoint("/bin/bash")
            .with_exposed_port(5432.tcp())
            .with_wait_for(WaitFor::message_on_stdout(
                "PostgreSQL init process complete; ready for start up.",
            ))
            .with_cmd(["-ec", BOOT])
            .with_mapped_port(0, 5432.tcp())
            .with_host_config_modifier(|host| {
                if let Some(entries) = &mut host.port_bindings {
                    for binding in entries.values_mut().flatten().flatten() {
                        binding.host_ip = Some("127.0.0.1".into());
                    }
                }
            })
            .with_env_var("POSTGRES_USER", OWNER)
            .with_env_var("POSTGRES_DB", "postgres")
            .with_env_var("POSTGRES_PASSWORD_FILE", "/tmp/fixture.pass")
            .with_env_var(
                "POSTGRES_INITDB_ARGS",
                "--auth-host=scram-sha-256 --auth-local=scram-sha-256",
            )
            .with_copy_to("/tmp/test_hba.conf", HBA)
            .with_copy_to("/docker-entrypoint-initdb.d/10-roles.sql", INIT)
            .with_startup_timeout(Duration::from_secs(90));
        for file in [
            "server.crt",
            "server.key",
            "fixture.pass",
            "service.pass",
            "migrator.pass",
        ] {
            request = request.with_copy_to(format!("/tmp/{file}"), keys.0.join(file));
        }
        let server = request
            .start()
            .await
            .map_err(|_| "無法啟動本機 PostgreSQL 測試容器")?;
        let port = timeout(
            Duration::from_secs(5),
            server.get_host_port_ipv4(5432.tcp()),
        )
        .await??;
        let resource = Self {
            keys,
            server,
            port,
            version,
        };
        resource.cluster().wait_for_startup().await?;
        Ok(resource)
    }

    pub(super) fn cluster(&self) -> Cluster {
        Cluster {
            directory: self.keys.0.clone(),
            container: self.server.id().to_owned(),
            owner: OWNER.into(),
            port: self.port,
            version: self.version,
        }
    }

    pub(super) async fn stop(self) -> Result {
        timeout(Duration::from_secs(30), self.server.rm()).await??;
        blocking(deadline(), "清理臨時目錄失敗", move || {
            self.keys.clean()?;
            Ok(())
        })
        .await
    }
}
