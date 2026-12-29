use super::*;
use crate::fixtures::settings;

mod flow;

#[tokio::test]
async fn accepted_stream_waits_for_previous_task_to_finish() {
    use hyper::rt::Executor as _;
    use tokio::sync::oneshot;

    let (sender, incoming) = mpsc::channel(STREAMS as usize);
    let executor = Executor(sender);
    let mut tasks = JoinSet::new();
    let (release, wait) = oneshot::channel();
    tasks.spawn(async move {
        let _ = wait.await;
    });
    for _ in 1..STREAMS {
        tasks.spawn(std::future::pending());
    }
    let (started, mut observed) = oneshot::channel();
    executor.execute(async move {
        let _ = started.send(());
    });
    {
        let pump = dispatch(incoming, &mut tasks);
        tokio::pin!(pump);
        std::future::poll_fn(|cx| {
            assert!(pump.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert_eq!(
            observed.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        release.send(()).expect("釋放上一批的最後一個工作");
        let delivered = tokio::select! {
            () = &mut pump => false,
            result = timeout(Duration::from_secs(1), observed) => matches!(result, Ok(Ok(()))),
        };
        assert!(delivered, "已接收的串流不得遺失");
    }
    tasks.shutdown().await;
}

#[test]
fn peers_and_settings_must_be_explicit_and_private() {
    let on = settings("[modules.http2]\nenabled=true");
    let off = settings("[modules.http2]\nenabled=false");
    assert!(!enabled(&off));
    assert!(requires_restart(&off, &on));
    assert!(check(&on, &BTreeMap::new()).is_err());
    assert!(internal(Ipv4Addr::LOCALHOST.into()));
    assert!(!internal(Ipv4Addr::new(203, 0, 113, 7).into()));
}

#[tokio::test]
async fn global_proxy_union_is_never_published_or_accepted_at_startup() -> Result<(), ServerError> {
    let config = |list: &str| {
        settings(&format!(
            "[http]\ntrusted_proxies=[{list}]\n[modules.http2]\nenabled=true"
        ))
    };
    let valid = config("'127.0.0.1/32', '::1/128'");
    let mut service = Service::start(attach(Application::default(), &valid)?, valid).await?;
    for list in [
        "",
        "'0.0.0.0/0'",
        "'::/0'",
        "'128.0.0.0/1','0.0.0.0/1'",
        "'::/1','8000::/1'",
    ] {
        let invalid = config(list);
        let app = attach(Application::default(), &invalid)?;
        assert!(crate::service::check(&app, &invalid).is_err());
        assert!(Service::start(app, invalid.clone()).await.is_err());
        assert!(matches!(
            service.reload(invalid).await,
            Err(ServerError::RestartRequired)
        ));
        assert!(service.gate.accepts_peer(crate::fixtures::local()));
        assert!(
            !service
                .gate
                .accepts_peer(Ipv4Addr::new(198, 51, 100, 1).into())
        );
        assert!(
            !service
                .gate
                .accepts_peer("2001:db8::1".parse().expect("有效 IPv6"))
        );
    }
    service.shutdown().await
}

#[test]
fn authority_is_required_and_conflicting_host_is_denied() {
    let allowed = vec!["localhost".to_string()];
    for (host, accepted) in [
        (None, true),
        (Some("localhost"), true),
        (Some("other"), false),
    ] {
        let mut request = axum::http::Request::builder()
            .uri("http://localhost/")
            .version(axum::http::Version::HTTP_2);
        if let Some(value) = host {
            request = request.header("host", value);
        }
        let request = request.body(Body::empty()).expect("合法請求");
        assert_eq!(
            crate::policy::valid_host(&request, &allowed).is_some(),
            accepted
        );
    }
}

#[tokio::test]
async fn handshake_advertises_the_exact_resource_limits() {
    use tokio::io::AsyncWriteExt;
    let (sender, _incoming) = mpsc::channel(STREAMS as usize);
    let (mut client, server) = tokio::io::duplex(4096);
    let handler = service_fn(|_: hyper::Request<hyper::body::Incoming>| async {
        Ok::<_, io::Error>(hyper::Response::new(Body::empty()))
    });
    let connection =
        builder(sender).serve_connection(TokioIo::new(frames::Limited::new(server)), handler);
    let mut owner = JoinSet::new();
    owner.spawn(connection);
    client
        .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
        .await
        .expect("傳送前言");
    let mut header = [0; 9];
    client.read_exact(&mut header).await.expect("讀取 SETTINGS");
    let [a, b, c, kind, flags, _, _, _, _] = header;
    assert_eq!((kind, flags), (4, 0));
    let len = u32::from_be_bytes([0, a, b, c]);
    assert!(len <= 64);
    let mut fields = BTreeMap::new();
    for _ in 0..len / 6 {
        fields.insert(
            client.read_u16().await.expect("設定識別碼"),
            client.read_u32().await.expect("設定值"),
        );
    }
    assert_eq!(fields.get(&4), Some(&16384));
    assert_eq!(fields.get(&3), Some(&8));
    assert_eq!(fields.get(&6), Some(&16384));
    owner.shutdown().await;
}

async fn next_frame(socket: &mut tokio::io::DuplexStream) -> io::Result<(u8, u8, Vec<u8>)> {
    let (_, kind, flags, data) = wire_frame(socket).await?;
    Ok((kind, flags, data))
}

async fn wire_frame(socket: &mut tokio::io::DuplexStream) -> io::Result<(u32, u8, u8, Vec<u8>)> {
    let mut header = [0; 9];
    socket.read_exact(&mut header).await?;
    let [a, b, c, kind, flags, d, e, f, g] = header;
    let len = u32::from_be_bytes([0, a, b, c]);
    assert!(len <= 16384);
    let mut data = vec![0; len as usize];
    socket.read_exact(&mut data).await?;
    Ok((u32::from_be_bytes([d, e, f, g]), kind, flags, data))
}

#[tokio::test]
async fn stop_sends_goaway_and_completes_the_handshake() -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::AsyncWriteExt;
    let config =
        settings("[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.http2]\nenabled=true");
    let application = attach(Application::default(), &config)?;
    let mut service = Service::start(application, config).await?;
    let (mut client, server) = tokio::io::duplex(4096);
    let (shutdown, stop) = watch::channel(());
    let connection = serve(server, crate::fixtures::local(), service.gate.clone(), stop);
    let peer = async move {
        client
            .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
            .await?;
        client.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await?;
        assert_eq!(next_frame(&mut client).await?.0, 4);
        client.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await?;
        let (kind, flags, _) = next_frame(&mut client).await?;
        assert_eq!((kind, flags), (4, 1));
        drop(shutdown);
        let mut confirmed = false;
        for _ in 0..6 {
            let (kind, flags, data) = next_frame(&mut client).await?;
            if kind == 6 && flags == 0 {
                client.write_all(&[0, 0, 8, 6, 1, 0, 0, 0, 0]).await?;
                client.write_all(&data).await?;
            }
            if kind == 7 {
                assert_eq!(data.get(4..8), Some([0; 4].as_slice()));
                if data.get(..4) == Some([0; 4].as_slice()) {
                    confirmed = true;
                    break;
                }
            }
        }
        assert!(confirmed);
        Ok::<_, io::Error>(())
    };
    let ((), outcome) = timeout(Duration::from_secs(3), async {
        tokio::join!(connection, peer)
    })
    .await?;
    outcome?;
    service.shutdown().await?;
    Ok(())
}
