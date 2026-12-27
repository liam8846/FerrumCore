use super::*;
use crate::fixtures::{PATH, descriptor, local};
use tokio::io::{AsyncWriteExt, DuplexStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

mod active;

async fn application() -> TestResult<Service> {
    let config = settings(
        "[http]\ntrusted_proxies=['127.0.0.1/32']\n[modules.http2]\nenabled=true\n[modules.demo]\nenabled=true",
    );
    let route = crate::Endpoint::query(crate::HttpMethod::Get, "demo.data", PATH, |_| async {
        Ok(crate::Reply::ok("x".repeat(60000)))
    })?;
    let app = Application::default().register(descriptor(), [route])?;
    Ok(Service::start(attach(app, &config)?, config).await?)
}

async fn handshake(io: &mut DuplexStream, window: u32) -> TestResult {
    io.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await?;
    io.write_all(&[0, 0, 12, 4, 0, 0, 0, 0, 0, 0, 5, 0, 1, 0, 0, 0, 4])
        .await?;
    io.write_u32(window).await?;
    assert_eq!(next_frame(io).await?.0, 4);
    io.write_all(&[0, 0, 0, 4, 1, 0, 0, 0, 0]).await?;
    let (kind, flags, _) = next_frame(io).await?;
    assert_eq!((kind, flags), (4, 1));
    Ok(())
}

async fn get(io: &mut DuplexStream, id: u32) -> TestResult {
    let mut headers = vec![0x82, 0x86, 0x01, 9];
    headers.extend_from_slice(b"localhost");
    headers.extend_from_slice(&[0x04, u8::try_from(PATH.len())?]);
    headers.extend_from_slice(PATH.as_bytes());
    io.write_all(&[0, 0, u8::try_from(headers.len())?, 1, 5])
        .await?;
    io.write_u32(id).await?;
    io.write_all(&headers).await?;
    Ok(())
}

async fn receive(io: &mut DuplexStream) -> TestResult {
    let mut output = Vec::new();
    let mut frames = 0;
    for _ in 0..16 {
        let (kind, flags, body) = next_frame(io).await?;
        if kind == 0 {
            frames += 1;
            output.extend_from_slice(&body);
            if flags & 1 == 1 {
                break;
            }
        } else {
            assert_eq!(kind, 1);
        }
    }
    assert!(frames >= 4);
    assert_eq!(output, serde_json::to_vec(&"x".repeat(60000))?);
    Ok(())
}

#[tokio::test]
async fn larger_peer_frame_size_never_increases_outbound_budget() -> TestResult {
    let mut service = application().await?;
    let (mut client, server) = tokio::io::duplex(131072);
    let (_shutdown, stop) = watch::channel(());
    let connection = serve(server, local(), service.gate.clone(), stop);
    let peer = async move {
        handshake(&mut client, 65535).await?;
        get(&mut client, 1).await?;
        receive(&mut client).await
    };
    let ((), checked) = timeout(Duration::from_secs(3), async {
        tokio::join!(connection, peer)
    })
    .await?;
    checked?;
    service.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn one_byte_peer_window_resets_stalled_stream_and_allows_new_work() -> TestResult {
    let mut service = application().await?;
    let (mut client, server) = tokio::io::duplex(131072);
    let (_shutdown, stop) = watch::channel(());
    let connection = serve(server, local(), service.gate.clone(), stop);
    let peer = async move {
        handshake(&mut client, 1).await?;
        get(&mut client, 1).await?;
        assert_eq!(next_frame(&mut client).await?.0, 1);
        let (kind, flags, body) = next_frame(&mut client).await?;
        assert_eq!((kind, flags, body.len()), (0, 0, 1));
        let (kind, _, _) = timeout(Duration::from_secs(6), next_frame(&mut client)).await??;
        assert_eq!(kind, 3);
        client
            .write_all(&[0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 4, 0, 0, 255, 255])
            .await?;
        assert_eq!(next_frame(&mut client).await?.0, 4);
        get(&mut client, 3).await?;
        receive(&mut client).await
    };
    let ((), checked) = timeout(Duration::from_secs(12), async {
        tokio::join!(connection, peer)
    })
    .await?;
    checked?;
    service.shutdown().await?;
    Ok(())
}
