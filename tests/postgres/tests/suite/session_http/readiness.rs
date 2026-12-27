//! 清理交易與主庫相容性探針各自排程，只重查探針，工作階段請求僅送一次。

use super::{Duration, Response, Result, sleep};

pub(super) async fn wait<F: Future<Output = Result<Response>>>(
    mut probe: impl FnMut() -> F,
    expected: u16,
) -> Result<(u16, Duration)> {
    let start = std::time::Instant::now();
    loop {
        let response = probe().await?;
        match response.status {
            200 | 503 => response.expect_status(response.status),
            _ => return Err("就緒探針回覆非預期狀態".into()),
        }
        if response.status == expected {
            return Ok((response.status, start.elapsed()));
        }
        sleep(Duration::from_millis(100)).await;
    }
}

fn reply(status: u16) -> std::future::Ready<Result<Response>> {
    std::future::ready(Ok(Response {
        status,
        cookie: None,
        body: r#"{"trace_id":"fixture"}"#.to_owned(),
    }))
}

#[tokio::test]
async fn readiness_requires_the_transition_and_rejects_other_errors() -> Result {
    let mut script = [503, 503, 200].into_iter();
    let (status, _) = wait(|| reply(script.next().expect("僅允許三次探針")), 200).await?;
    assert_eq!(status, 200);
    assert!(script.next().is_none());
    assert!(wait(|| reply(500), 200).await.is_err());
    for (observed, expected) in [(200, 503), (503, 200)] {
        assert!(
            tokio::time::timeout(
                Duration::from_millis(150),
                wait(|| reply(observed), expected)
            )
            .await
            .is_err()
        );
    }
    Ok(())
}
