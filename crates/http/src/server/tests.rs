use std::net::{Ipv4Addr, SocketAddr};

use proptest::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

proptest! {
    #[test]
    fn decimal_port_acceptance_matches_nonzero_u16(value in 0u32..=131_072){
        let parsed=Options::parse(["--port".into(),value.to_string().into()]);
        prop_assert_eq!(parsed.is_ok(),(1..=65535).contains(&value));
        let padded=Options::parse(["--port".into(),format!("0{value}").into()]);
        prop_assert!(padded.is_err());
    }
}

use super::*;

#[tokio::test(start_paused = true)]
async fn inspection_checks_cannot_restart_the_clock() -> Result<(), ServerError> {
    let mut app = Application::default();
    for id in ["db.ready", "quota.ready"] {
        let check = ferrum_health::Check {
            id: id.parse()?,
            owner: "db".parse()?,
            required: true,
            timeout: Duration::from_secs(1),
            ttl: Duration::from_secs(6),
        };
        app = app.require(check, || async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            true
        })?;
    }
    let end = Instant::now() + Duration::from_secs(1);
    assert!(matches!(
        inspect(app, fixtures::settings(""), false, end).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(Instant::now(), end);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn shutdown_uses_the_live_generation_and_caps_slow_metrics() -> Result<(), ServerError> {
    let mut service = fixtures::start("").await;
    assert!(
        service
            .reload(fixtures::settings("runtime.drain_timeout='240ms'"))
            .await?
    );
    let start = Instant::now();
    let end = service.begin_shutdown();
    assert_eq!(end, start + Duration::from_millis(240));
    tokio::time::advance(Duration::from_millis(100)).await;
    assert_eq!(service.begin_shutdown(), end);
    let mut metrics = JoinSet::new();
    metrics.spawn(std::future::pending());
    let (result, other) = tokio::join!(drain_metrics(&mut metrics, end), service.shutdown());
    assert!(matches!(result, Err(ServerError::Shutdown)));
    other?;
    assert_eq!(Instant::now(), end);
    assert!(metrics.join_next().await.expect("保留任務").is_err());
    Ok(())
}
use crate::fixtures::{self, ENABLED};

#[test]
fn option_conflicts_and_non_canonical_ports_are_rejected() {
    for args in [
        "--port",
        "--port 0",
        "--port 02",
        "--port -1",
        "--port 65536",
        "--port 1 --port 1",
        "--check --check",
        "--schema --port 1",
        "--schema --check",
        "--schema --schema",
        "--schema --openapi",
        "--openapi --port 3100",
        "--openapi --check",
        "--openapi --openapi",
        "--other",
    ] {
        assert!(
            Options::parse(args.split_whitespace().map(Into::into)).is_err(),
            "{args}"
        );
    }
    let options =
        Options::parse(["--check", "--port", "65535"].map(Into::into)).expect("合法的覆寫");
    assert_eq!(options.port, Some(65535));
    assert!(options.check);
    assert!(Options::parse(["--openapi".into()]).is_ok_and(|args| args.openapi));
}

async fn exchange(address: SocketAddr, request: &str) -> io::Result<String> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(request.as_bytes()).await?;
    read_message(&mut BufReader::new(stream)).await
}

async fn read_message(socket: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> io::Result<String> {
    let mut header = String::new();
    while !header.ends_with("\r\n\r\n") {
        let available = 16_384usize.saturating_sub(header.len());
        let n = (&mut *socket)
            .take(available as u64)
            .read_line(&mut header)
            .await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    let mut sizes = header
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .map(|(_, s)| s.trim());
    let size = sizes
        .next()
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n <= 16_384)
        .ok_or(io::ErrorKind::InvalidData)?;
    if sizes.next().is_some()
        || header
            .to_ascii_lowercase()
            .contains("\r\ntransfer-encoding:")
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; size];
    socket.read_exact(&mut body).await?;
    header.push_str(std::str::from_utf8(&body).map_err(io::Error::other)?);
    Ok(header)
}

#[tokio::test]
async fn incomplete_and_ambiguous_responses_are_never_counted_as_success() {
    for raw in [
        "HTTP/1.1 200 OK\r\n",
        "HTTP/1.1 200 OK\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nab",
        "HTTP/1.1 200 OK\r\nContent-Length: 16385\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n",
    ] {
        assert!(read_message(&mut raw.as_bytes()).await.is_err());
    }
}

async fn pipeline(mut persistent: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
    let pair = "GET /health/live HTTP/1.1\r\nHost: localhost\r\n\r\nGET /health/ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    persistent
        .write_all(pair.as_bytes())
        .await
        .expect("寫入連續請求");
    let mut text = String::new();
    timeout(
        Duration::from_secs(3),
        persistent.take(32_768).read_to_string(&mut text),
    )
    .await
    .expect("連續請求須結束")
    .expect("持續連線回應");
    assert_eq!(text.matches("HTTP/1.1 200 OK").count(), 2, "{text}");
}

#[tokio::test(start_paused = true)]
async fn pipelined_probes_receive_independent_responses() {
    let service = fixtures::start("").await;
    let (_signal, stop) = watch::channel(());
    let (client, server) = tokio::io::duplex(4096);
    tokio::join!(
        pipeline(client),
        transport(server, fixtures::local(), service.gate, stop)
    );
}

async fn sequential(address: SocketAddr) -> io::Result<()> {
    let stream = TcpStream::connect(address).await?;
    let mut socket = BufReader::new(stream);
    let mut responses = Vec::new();
    for path in ["live", "ready"] {
        let request = format!("GET /health/{path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        socket.get_mut().write_all(request.as_bytes()).await?;
        let header = read_message(&mut socket).await?;
        assert!(header.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(header.contains("content-length: 0\r\n"));
        responses.push(
            header
                .lines()
                .find(|line| line.starts_with("x-request-id: "))
                .expect("請求識別")
                .to_owned(),
        );
    }
    assert_eq!(responses.len(), 2);
    assert_ne!(responses.first(), responses.last());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn early_rejection_with_a_pending_body_announces_close() -> io::Result<()> {
    let service = fixtures::start("").await;
    let (_signal, stop) = watch::channel(());
    let (client, server) = tokio::io::duplex(4096);
    let exchange = async {
        let mut client = BufReader::new(client);
        client
            .get_mut()
            .write_all(
                b"POST /api/v1/absent HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\n\r\n",
            )
            .await?;
        let response = read_message(&mut client).await?;
        assert!(response.starts_with("HTTP/1.1 404"));
        assert!(
            response
                .to_ascii_lowercase()
                .contains("\r\nconnection: close\r\n")
        );
        Ok::<(), io::Error>(())
    };
    let wait = async {
        tokio::join!(
            exchange,
            transport(server, fixtures::local(), service.gate, stop)
        )
    };
    let (result, ()) = timeout(Duration::from_secs(1), wait)
        .await
        .expect("拒絕不等候剩餘內容");
    result
}

#[tokio::test(start_paused = true)]
async fn idle_keep_alive_finishes_when_the_service_drains() -> io::Result<()> {
    let service = fixtures::start("").await;
    let (signal, stop) = watch::channel(());
    let (client, server) = tokio::io::duplex(4096);
    let client = async {
        let mut client = BufReader::new(client);
        client
            .get_mut()
            .write_all(b"GET /health/live HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await?;
        let response = read_message(&mut client).await?;
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        drop(signal);
        let mut remaining = Vec::new();
        assert_eq!(client.take(4096).read_to_end(&mut remaining).await?, 0);
        Ok::<(), io::Error>(())
    };
    let wait = async {
        tokio::join!(
            client,
            transport(server, fixtures::local(), service.gate, stop)
        )
    };
    let (result, ()) = timeout(Duration::from_secs(1), wait)
        .await
        .expect("關閉不應等到閒置逾時");
    result
}

async fn check_transport(address: SocketAddr) {
    sequential(address).await.expect("同一個 TCP 連線逐筆往返");
    for path in ["startup", "ready", "live"] {
        let request = format!("GET /health/{path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let response = timeout(Duration::from_secs(3), exchange(address, &request))
            .await
            .expect("探針須於期限內回應")
            .expect("收到探針回應");
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
        assert!(response.contains("x-request-id: "));
        assert!(response.contains("x-trace-id: "));
    }
    let post = "POST /api/v1/echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 11\r\nContent-Type: application/json\r\n\r\n{\"value\":9}";
    let response = exchange(address, post).await.expect("成功操作");
    assert!(response.ends_with("\r\n\r\n9"), "{response}");
    let missing = "GET /other HTTP/1.1\r\nHost: localhost\r\nAccept-Language: en\r\nX-Request-Id: fake\r\n\r\n";
    let response = exchange(address, missing).await.expect("安全錯誤");
    assert!(response.starts_with("HTTP/1.1 404"));
    assert!(response.contains("application/problem+json"));
    assert!(response.contains("Not found"));
    assert!(!response.contains("fake"));
}

#[tokio::test]
async fn loopback_serves_multiple_connections_and_stops_on_signal() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("測試埠");
    let address = listener.local_addr().expect("已接聽");
    let (signal, stopping) = oneshot::channel();
    let mut service = fixtures::start(ENABLED).await;
    let input = Input {
        jobs: ferrum_runtime::Blocking::new(4).expect("監看工作上限"),
        file: "config/default.toml".into(),
        environment: vec![],
        port: None,
    };
    let server = serve(listener, true, &mut service, Arc::new(input), None, async {
        stopping.await.map_err(io::Error::other)
    });
    let client = async {
        check_transport(address).await;
        signal.send(()).expect("通知停止");
    };
    let (result, ()) = timeout(Duration::from_secs(8), async {
        tokio::join!(server, client)
    })
    .await
    .expect("服務須於時限內完成");
    result.expect("正常停止");
    assert!(TcpStream::connect(address).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn shutdown_aborts_connections_that_exceed_their_budget() {
    let mut service = fixtures::start("[runtime]\ndrain_timeout='10ms'").await;
    let gate = Arc::clone(&service.gate);
    let mut tasks = JoinSet::new();
    tasks.spawn(std::future::pending::<()>());
    assert!(matches!(
        drain_connections(&mut tasks, Instant::now() + service.drain_timeout).await,
        Err(ServerError::Shutdown)
    ));
    assert!(join_all(&mut tasks).await.is_err());
    service.shutdown().await.expect("關閉");
    assert_eq!(
        gate.respond(fixtures::probe(), fixtures::ids(), fixtures::local())
            .await
            .status(),
        503
    );
}

#[tokio::test(start_paused = true)]
async fn accept_loop_exits_cleanly_when_stop_signal_closes() -> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("測試埠");
    let service = fixtures::start("").await;
    let (signal, stop) = watch::channel(());
    let mut tasks = JoinSet::new();
    drop(signal);
    accept(&listener, true, service.gate, 8, &mut tasks, stop).await
}

#[tokio::test]
async fn concurrent_shutdown_and_drain_complete_within_single_budget() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("測試埠");
    let address = listener.local_addr().expect("已接聽");
    let (signal, stopping) = oneshot::channel();
    let mut service = fixtures::start("[runtime]\ndrain_timeout='50ms'").await;
    let input = Input {
        jobs: ferrum_runtime::Blocking::new(4).expect("監看工作上限"),
        file: "config/default.toml".into(),
        environment: vec![],
        port: None,
    };
    let server = serve(listener, true, &mut service, Arc::new(input), None, async {
        stopping.await.map_err(io::Error::other)
    });
    let client = async {
        let mut stream = TcpStream::connect(address).await.expect("連線測試");
        stream
            .write_all(b"GET /health/live HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .expect("寫入請求");
        let mut reader = BufReader::new(stream);
        let response = read_message(&mut reader).await.expect("讀取回應");
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        signal.send(()).expect("通知關閉");
        reader.get_mut().shutdown().await.expect("關閉寫入半部");
        let mut tail = Vec::new();
        let _ = reader.take(64).read_to_end(&mut tail).await;
    };
    let (result, ()) = timeout(Duration::from_secs(2), async {
        tokio::join!(server, client)
    })
    .await
    .expect("併行排空須於期限內結束");
    result.expect("正常完成排空");
}

#[tokio::test]
async fn maintenance_is_notified_and_drained_on_shutdown() -> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let (done, finished) = oneshot::channel();
    let app = fixtures::application().maintenance(move |mut stop| async move {
        let _ = stop.changed().await;
        done.send(()).map_err(|_| ServerError::State)
    })?;
    let mut service = Service::start(app, fixtures::settings(ENABLED)).await?;
    let input = Input {
        jobs: ferrum_runtime::Blocking::new(4).expect("監看工作上限"),
        file: "config/default.toml".into(),
        environment: vec![],
        port: None,
    };
    serve(listener, true, &mut service, Arc::new(input), None, async {
        Ok(())
    })
    .await?;
    finished.await.map_err(|_| ServerError::State)
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_rejects_late_connection_and_metrics_completion() {
    let mut connections = JoinSet::new();
    let mut metrics = JoinSet::new();
    let mut maintenance = JoinSet::new();
    let end = Instant::now();
    assert!(matches!(
        drain_connections(&mut connections, end).await,
        Err(ServerError::Shutdown)
    ));
    assert!(matches!(
        drain_metrics(&mut metrics, end).await,
        Err(ServerError::Shutdown)
    ));
    assert!(matches!(
        drain_maintenance(&mut maintenance, end).await,
        Err(ServerError::Shutdown)
    ));
}

mod lifecycle;
