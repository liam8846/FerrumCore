use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream, lookup_host};

use super::{Command, Fixture, Path, Result, Stdio, fs};

enum Expected {
    Connected,
    Forbidden,
}

struct Loopback {
    ipv4: TcpListener,
    ipv6: Option<TcpListener>,
    port: u16,
}

impl Loopback {
    async fn bind() -> Result<Self> {
        let ipv4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = ipv4.local_addr()?.port();
        let mut ipv6 = None;
        for address in lookup_host(("localhost", port)).await? {
            match address.ip() {
                IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST => {}
                IpAddr::V6(ip) if ip == Ipv6Addr::LOCALHOST => {
                    if ipv6.is_none() {
                        ipv6 = Some(TcpListener::bind(address).await?);
                    }
                }
                _ => return Err("localhost 未解析至預期的回送位址".into()),
            }
        }
        Ok(Self { ipv4, ipv6, port })
    }

    async fn accept(&self) -> std::io::Result<TcpStream> {
        let (socket, _) = if let Some(ipv6) = &self.ipv6 {
            tokio::select! {
                result = self.ipv4.accept() => result?,
                result = ipv6.accept() => result?,
            }
        } else {
            self.ipv4.accept().await?
        };
        Ok(socket)
    }

    fn assert_empty(self) -> Result {
        for listener in std::iter::once(self.ipv4).chain(self.ipv6) {
            let socket = listener.into_std()?;
            socket.set_nonblocking(true)?;
            assert_eq!(
                socket.accept().err().map(|e| e.kind()),
                Some(ErrorKind::WouldBlock)
            );
        }
        Ok(())
    }
}

async fn relay(mut input: TcpStream, port: u16) -> std::io::Result<()> {
    let mut output = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    let (up, down) = tokio::io::copy_bidirectional(&mut input, &mut output).await?;
    assert!(up > 0 && down > 0);
    Ok(())
}

async fn verify_dns(fixture: &Fixture<'_>, program: &Path, work: &Path) -> Result {
    let listeners = Loopback::bind().await?;
    let client = candidate(
        fixture,
        program,
        work,
        "localhost",
        None,
        listeners.port,
        Expected::Connected,
    );
    tokio::pin!(client);
    let mut jobs = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            done = &mut client => {
                done?;
                break;
            }
            socket = listeners.accept() => {
                assert!(jobs.len() < 4);
                jobs.spawn(relay(socket?, fixture.cluster.port));
            }
        }
    }
    assert!(!jobs.is_empty());
    while let Some(result) = jobs.join_next().await {
        result??;
    }
    listeners.assert_empty()
}

pub(super) async fn check(fixture: &Fixture<'_>, program: &Path) -> Result {
    let cluster = &fixture.cluster;
    let work = cluster.directory.join(format!("address-{}", fixture.name));
    fs::create_dir_all(work.join("config")).await?;
    fs::write(work.join("config/default.toml"), "version=1\n").await?;
    let verify = |host, address, port, expected| {
        candidate(fixture, program, &work, host, address, port, expected)
    };
    if cfg!(windows) {
        verify_dns(fixture, program, &work).await?;
    } else {
        verify("localhost", None, cluster.port, Expected::Connected).await?;
    }
    verify(
        "127.0.0.1",
        Some("127.0.0.2"),
        cluster.port,
        Expected::Connected,
    )
    .await?;
    verify(
        "localhost",
        Some("127.0.0.1"),
        cluster.port,
        Expected::Forbidden,
    )
    .await?;

    let observer = Loopback::bind().await?;
    let port = observer.port;
    for address in ["127.0.0.1", "", "invalid"] {
        verify("localhost", Some(address), port, Expected::Forbidden).await?;
    }
    observer.assert_empty()?;
    eprintln!(
        "postgres.destination version={} tls=2 forbidden=4 unexpected_connections=0",
        cluster.version
    );
    Ok(())
}

async fn candidate(
    fixture: &Fixture<'_>,
    program: &Path,
    work: &Path,
    host: &str,
    address: Option<&str>,
    port: u16,
    expected: Expected,
) -> Result {
    let dir = &fixture.cluster.directory;
    let mut command = Command::new(program);
    command.current_dir(work).env_clear();
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    if let Some(ip) = address {
        command.env("PGHOSTADDR", ip);
    }
    let started = std::time::Instant::now();
    let mut child = command
        .arg("--check")
        .env("FERRUM_POSTGRES", "required")
        .env("PGHOST", "127.0.0.1")
        .env("FERRUM_DB_HOST", host)
        .env("FERRUM_DB_PORT", port.to_string())
        .env("FERRUM_DB_NAME", &fixture.name)
        .env("FERRUM_DB_CA_FILE", dir.join("ca.crt"))
        .env("FERRUM_DB_SERVICE_PASSWORD_FILE", dir.join("service.pass"))
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut log = String::new();
    let stderr = child.stderr.take().ok_or("缺少診斷通道")?;
    let count = stderr.take(65_537).read_to_string(&mut log).await?;
    assert!(count <= 65_536);
    let status = child.wait().await?;
    match expected {
        Expected::Connected => assert!(
            status.success(),
            "受控目的地連線檢查失敗 dns={} db_timeout={} dependency={} forbidden={} elapsed_ms={}",
            host == "localhost",
            log.contains("db.timeout"),
            log.contains("server.dependency"),
            log.contains("postgres.forbidden_pg_env"),
            started.elapsed().as_millis()
        ),
        Expected::Forbidden => {
            assert_eq!(status.code(), Some(1));
            assert!(log.contains("database.failed"));
            assert!(log.contains("postgres.forbidden_pg_env"));
            assert!(log.contains("server.dependency"));
        }
    }
    Ok(())
}
