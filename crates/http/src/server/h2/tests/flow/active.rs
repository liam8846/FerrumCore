use super::*;
use std::convert::Infallible;
use tokio::sync::{mpsc, oneshot};

struct Active {
    finish: oneshot::Sender<()>,
    dropped: oneshot::Receiver<Infallible>,
}

async fn controlled(capacity: usize) -> TestResult<(Service, mpsc::Receiver<Active>)> {
    let config = settings(&format!(
        "[runtime]\nmax_in_flight={capacity}\n[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.http2]\nenabled=true\n[modules.demo]\nenabled=true"
    ));
    let (entered, rx) = mpsc::channel(16);
    let route = crate::Endpoint::query(crate::HttpMethod::Get, "demo.data", PATH, move |_| {
        let entered = entered.clone();
        async move {
            let (finish, wait) = oneshot::channel();
            let (guard, dropped) = oneshot::channel::<Infallible>();
            entered
                .try_send(Active { finish, dropped })
                .map_err(|_| crate::ApiError::forbidden())?;
            wait.await.map_err(|_| crate::ApiError::forbidden())?;
            drop(guard);
            Ok(crate::Reply::ok(7u8))
        }
    })?;
    let app = Application::default().register(descriptor(), [route])?;
    let service = Service::start(attach(app, &config)?, config).await?;
    assert_eq!(service.connection_limit, 32);
    Ok((service, rx))
}

async fn response(io: &mut DuplexStream, id: u32) -> TestResult<Vec<u8>> {
    let (stream, kind, _, _) = wire_frame(io).await?;
    assert_eq!((stream, kind), (id, 1));
    let mut data = Vec::new();
    loop {
        let (stream, kind, flags, body) = wire_frame(io).await?;
        assert_eq!((stream, kind), (id, 0));
        data.extend_from_slice(&body);
        assert!(data.len() <= 65536);
        if flags & 1 == 1 {
            return Ok(data);
        }
    }
}

async fn cancel(client: &mut DuplexStream, id: u32, active: Active) -> TestResult {
    client.write_all(&[0, 0, 4, 3, 0]).await?;
    client.write_u32(id).await?;
    client.write_u32(8).await?;
    active
        .dropped
        .await
        .expect_err("遠端取消必須釋放執行中的工作");
    assert!(active.finish.is_closed());
    Ok(())
}

#[tokio::test]
async fn ninth_stream_is_refused_until_a_confirmed_server_cancellation() -> TestResult {
    let (mut service, mut entered) = controlled(16).await?;
    let (mut client, server) = tokio::io::duplex(65536);
    let (_sender, stop) = watch::channel(());
    let connection = serve(server, local(), service.gate.clone(), stop);
    let peer = async move {
        handshake(&mut client, 16384).await?;
        let mut held = Vec::new();
        for i in 0..8 {
            get(&mut client, 1 + i * 2).await?;
            held.push(entered.recv().await.ok_or("未進入處理器")?);
        }
        get(&mut client, 17).await?;
        let (id, kind, _, reason) = wire_frame(&mut client).await?;
        assert_eq!((id, kind, reason), (17, 3, 7u32.to_be_bytes().to_vec()));
        assert!(matches!(
            entered.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        cancel(&mut client, 15, held.pop().ok_or("缺少待取消工作")?).await?;
        get(&mut client, 19).await?;
        let next = entered.recv().await.ok_or("取消後未重新准入")?;
        next.finish.send(()).expect("恢復新工作");
        assert_eq!(response(&mut client, 19).await?, b"7");
        for (i, active) in held.into_iter().enumerate() {
            cancel(&mut client, 1 + u32::try_from(i)? * 2, active).await?;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let ((), result) = timeout(Duration::from_secs(3), async {
        tokio::join!(connection, peer)
    })
    .await?;
    result?;
    service.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn shared_admission_releases_only_after_the_server_drops_the_handler() -> TestResult {
    let (mut service, mut entered) = controlled(1).await?;
    let (mut first, a) = tokio::io::duplex(65536);
    let (mut other, b) = tokio::io::duplex(65536);
    let (_sender, stop) = watch::channel(());
    let one = serve(a, local(), service.gate.clone(), stop.clone());
    let two = serve(b, local(), service.gate.clone(), stop);
    let peer = async move {
        handshake(&mut first, 16384).await?;
        handshake(&mut other, 16384).await?;
        get(&mut first, 1).await?;
        let held = entered.recv().await.ok_or("缺少執行中工作")?;
        get(&mut other, 1).await?;
        let failed = serde_json::from_slice::<serde_json::Value>(&response(&mut other, 1).await?)?;
        assert_eq!(failed.get("status").and_then(|v| v.as_u64()), Some(503));
        assert!(failed.get("trace_id").is_some());
        assert!(matches!(
            entered.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        cancel(&mut first, 1, held).await?;
        get(&mut other, 3).await?;
        let next = entered.recv().await.ok_or("缺少重新准入的處理器")?;
        next.finish.send(()).expect("正常完成");
        assert_eq!(response(&mut other, 3).await?, b"7");
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let ((), (), result) = timeout(Duration::from_secs(3), async {
        tokio::join!(one, two, peer)
    })
    .await?;
    result?;
    service.shutdown().await?;
    Ok(())
}

async fn confirm_goaway(client: &mut DuplexStream, last: u32) -> TestResult {
    let mut initial = false;
    for _ in 0..6 {
        let (id, kind, flags, data) = wire_frame(client).await?;
        assert_eq!(id, 0);
        match kind {
            6 if flags == 0 => {
                client.write_all(&[0, 0, 8, 6, 1, 0, 0, 0, 0]).await?;
                client.write_all(&data).await?;
            }
            7 => {
                assert_eq!(data.get(4..8), Some([0; 4].as_slice()));
                if data.get(..4) == Some(last.to_be_bytes().as_slice()) {
                    assert!(initial);
                    return Ok(());
                }
                assert_eq!(data.get(..4), Some(0x7fff_ffffu32.to_be_bytes().as_slice()));
                initial = true;
            }
            _ => return Err("非預期排空框架".into()),
        }
    }
    Err("未確認最後串流".into())
}

#[tokio::test]
async fn graceful_stop_keeps_admitted_work_alive_through_final_goaway() -> TestResult {
    let (mut service, mut entered) = controlled(8).await?;
    let (mut client, server) = tokio::io::duplex(65536);
    let (shutdown, stop) = watch::channel(());
    let connection = serve(server, local(), service.gate.clone(), stop);
    let peer = async move {
        handshake(&mut client, 16384).await?;
        get(&mut client, 1).await?;
        let held = entered.recv().await.ok_or("缺少排空中工作")?;
        drop(shutdown);
        confirm_goaway(&mut client, 1).await?;
        held.finish.send(()).expect("既有工作仍可完成");
        assert_eq!(response(&mut client, 1).await?, b"7");
        let mut rest = Vec::new();
        client.take(32768).read_to_end(&mut rest).await?;
        assert!(rest.is_empty());
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let ((), result) = timeout(Duration::from_secs(3), async {
        tokio::join!(connection, peer)
    })
    .await?;
    result?;
    service.shutdown().await?;
    Ok(())
}
