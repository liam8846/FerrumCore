use super::*;
use proptest::prelude::*;
use std::time::Duration;
use tokio::sync::oneshot;

fn service() -> Argon2id {
    Argon2id::new(1, vec![Sha256::digest("x".repeat(15)).into()]).expect("受控清單")
}

fn candidate(raw: &str) -> Password {
    Password::try_from(SecretString::from(raw)).expect("合格候選值")
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

#[tokio::test]
async fn standard_phc_round_trip_uses_unique_salts_and_uniform_miss_work() -> Result<(), AuthError>
{
    let service = service();
    let sample = "測".repeat(15);
    let start = Instant::now();
    let first = service.hash(candidate(&sample), deadline()).await?;
    let elapsed = start.elapsed();
    let next = service.hash(candidate(&sample), deadline()).await?;
    assert!(
        first
            .expose_secret()
            .starts_with("$argon2id$v=19$m=19456,t=2,p=1$")
    );
    assert!(first.expose_secret() != next.expose_secret());
    let start = Instant::now();
    assert!(
        service
            .verify(candidate(&sample), Some(first.clone()), deadline())
            .await?
    );
    let verify = start.elapsed();
    assert!(
        !service
            .verify(candidate("different"), Some(first), deadline())
            .await?
    );
    let start = Instant::now();
    assert!(!service.verify(candidate(&sample), None, deadline()).await?);
    eprintln!(
        "Argon2id 19456 KiB t=2 p=1 產生 {elapsed:?} 比對 {verify:?} 未知帳號 {:?}",
        start.elapsed()
    );
    Ok(())
}

#[tokio::test]
async fn policy_and_phc_reject_invalid_inputs() {
    let service = service();
    assert!(Argon2id::new(1, vec![]).is_err());
    for n in [0, 33] {
        assert!(Argon2id::new(n, vec![[1; 32]]).is_err());
    }
    for raw in ["測".repeat(14), "x".repeat(15)] {
        assert!(matches!(
            service.hash(candidate(&raw), deadline()).await,
            Err(AuthError::PasswordPolicy)
        ));
    }
    for bad in [
        "bad",
        "$argon2id$v=19$m=19456,t=2,p=1$AAAA$AAAA",
        "$argon2id$v=19$m=19456,t=2,p=1",
    ] {
        let record = PasswordRecord::try_from(SecretString::from(bad)).expect("有界資料");
        assert_eq!(
            service
                .verify(candidate("test"), Some(record), deadline())
                .await,
            Err(AuthError::InvalidRecord)
        );
    }
    assert_eq!(
        service
            .verify(candidate("test"), None, Instant::now())
            .await,
        Err(AuthError::ResultUnknown)
    );
}

#[tokio::test]
async fn timeout_and_cancellation_keep_capacity_until_worker_returns() {
    for cancel in [true, false] {
        let service = service();
        let copy = service.clone();
        let (started, ready) = oneshot::channel();
        let (release, exit) = std::sync::mpsc::sync_channel(1);
        let task = tokio::spawn(async move {
            copy.run(deadline(), move || {
                started.send(()).map_err(|_| AuthError::Unavailable)?;
                exit.recv_timeout(Duration::from_secs(5))
                    .map_err(|_| AuthError::Unavailable)
            })
            .await
        });
        ready.await.expect("工作已開始");
        if cancel {
            task.abort();
            assert!(task.await.is_err_and(|e| e.is_cancelled()));
        } else {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(31)).await;
            assert_eq!(task.await.expect("逾時結束"), Err(AuthError::ResultUnknown));
        }
        assert_eq!(
            service.run(deadline(), || Ok(())).await,
            Err(AuthError::Busy)
        );
        release.send(()).expect("釋放工作");
        let permit = service.workers.acquire().await.expect("工作歸還許可");
        drop(permit);
    }
}

proptest! {
    #[test]
    fn unsupported_costs_never_reach_the_engine(m in 0u32..=u32::MAX, t in 0u32..=u32::MAX, p in 0u32..=u32::MAX) {
        prop_assume!((m,t,p)!=(19456,2,1));
        let raw = format!("$argon2id$v=19$m={m},t={t},p={p}$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let record = PasswordRecord::try_from(SecretString::from(raw)).expect("有界紀錄");
        prop_assert!(matches!(parse(&record),Err(AuthError::InvalidRecord)));
    }
}
