use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{Instant, timeout};

use super::{bind, serve};
use crate::{Application, ServerError};

async fn send_raw(address: SocketAddr, request: &str) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut reader = BufReader::new(stream);
    let mut message = String::new();
    while !message.ends_with("\r\n\r\n") {
        let available = 16_384usize.saturating_sub(message.len());
        if (&mut reader)
            .take(available as u64)
            .read_line(&mut message)
            .await?
            == 0
        {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
    let length = message
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, val)| val.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(16_384);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    message.push_str(std::str::from_utf8(&body).map_err(std::io::Error::other)?);
    Ok(message)
}

#[test]
fn metrics_endpoint_rejects_unspecified_bind_and_duplicate_registration() {
    let unspecified_v4 = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 9090));
    let unspecified_v6 = SocketAddr::from((Ipv6Addr::UNSPECIFIED, 9090));
    assert!(
        Application::default()
            .metrics_endpoint(unspecified_v4, String::new)
            .is_err()
    );
    assert!(
        Application::default()
            .metrics_endpoint(unspecified_v6, String::new)
            .is_err()
    );
    let local = SocketAddr::from((Ipv4Addr::LOCALHOST, 9090));
    assert!(
        Application::default()
            .metrics_endpoint(local, String::new)
            .expect("第一次註冊應成功")
            .metrics_endpoint(local, String::new)
            .is_err()
    );
}

#[tokio::test]
async fn metrics_endpoint_serves_prometheus_text_and_rejects_other_routes()
-> Result<(), ServerError> {
    let listener = bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let address = listener.local_addr()?;
    let (signal, stop) = watch::channel(None);
    let render = Arc::new(|| "ferrum_http_requests_total 3\n".to_owned());
    let task = tokio::spawn(serve(listener, render, stop));

    let ok_res = send_raw(address, "GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert!(ok_res.is_ok(), "ok failed: {ok_res:?}");
    let ok = ok_res?;
    assert!(ok.starts_with("HTTP/1.1 200 OK\r\n"), "{ok}");
    assert!(ok.contains("text/plain; version=0.0.4; charset=utf-8"));
    assert!(ok.contains("x-content-type-options: nosniff"));
    assert!(ok.contains("cache-control: no-store"));
    assert!(ok.ends_with("ferrum_http_requests_total 3\n"), "{ok}");

    let missing_res = send_raw(
        address,
        "GET /health/ready HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(missing_res.is_ok(), "missing failed: {missing_res:?}");
    let missing = missing_res?;
    assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");

    let wrong_res = send_raw(address, "POST /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
    assert!(wrong_res.is_ok(), "wrong failed: {wrong_res:?}");
    let wrong_method = wrong_res?;
    assert!(wrong_method.starts_with("HTTP/1.1 405"), "{wrong_method}");
    assert!(
        wrong_method
            .to_ascii_lowercase()
            .contains("\r\nallow: get\r\n"),
        "{wrong_method}"
    );

    signal.send_replace(Some(Instant::now() + Duration::from_secs(1)));
    drop(signal);
    timeout(Duration::from_secs(2), task)
        .await
        .map_err(|_| ServerError::Shutdown)?
        .map_err(|_| ServerError::State)??;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_prevents_reporting_late_probe_tasks_as_drained() {
    let mut tasks = tokio::task::JoinSet::new();
    assert!(matches!(
        super::drain(&mut tasks, Instant::now()).await,
        Err(ServerError::Shutdown)
    ));
}
