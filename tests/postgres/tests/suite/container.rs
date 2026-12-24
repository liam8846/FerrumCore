use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use testcontainers::{
    ContainerAsync, GenericImage, ImageExt,
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
};

use super::{Result, fixture::Cluster};

const IMAGE: &str = "18.7@sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328";
const OWNER: &str = "fixture_container";
const BOOT: &str = r#"chown postgres:postgres /tmp/*.pass /tmp/server.key
chmod 0600 /tmp/*.pass /tmp/server.key
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_min_protocol_version=TLSv1.2 \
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
    fn create() -> Result<Self> {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let parent = std::env::temp_dir().canonicalize()?;
        let path = parent.join(format!("ferrum-sandbox-{seed}"));
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
        builder.create(&path)?;
        let keys = Self(path);
        keys.certificates()?;
        for name in ["fixture.pass", "service.pass", "migrator.pass"] {
            let output = Command::new("openssl")
                .args(["rand", "-hex", "32"])
                .output()?;
            if !output.status.success() {
                return Err("產生臨時密碼失敗".into());
            }
            fs::write(
                keys.0.join(name),
                std::str::from_utf8(&output.stdout)?.trim(),
            )?;
        }
        Ok(keys)
    }

    fn certificates(&self) -> Result {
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
        )?;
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
        )?;
        fs::write(
            self.0.join("server.ext"),
            "subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n",
        )?;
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

fn openssl(path: &Path, args: &[&str]) -> Result {
    let output = Command::new("openssl")
        .current_dir(path)
        .args(args)
        .output()?;
    if !output.status.success() {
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
        let keys = Keys::create()?;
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
        let port = server.get_host_port_ipv4(5432.tcp()).await?;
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
            owner: OWNER.into(),
            port: self.port,
            version: self.version,
        }
    }

    pub(super) async fn stop(self) -> Result {
        self.server.rm().await?;
        self.keys.clean()?;
        Ok(())
    }
}
