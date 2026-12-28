use super::*;
use ferrum_error::{ErrorCategory, FerrumError, Retry};
use std::{sync::mpsc, time::Duration};

#[tokio::test]
async fn cancelled_waiter_does_not_restore_capacity_before_worker_exit() -> Result<(), RuntimeError>
{
    let jobs = Blocking::new(1)?;
    let end = Instant::now() + Duration::from_secs(3);
    let (started, wait) = oneshot::channel();
    let (release, hold) = mpsc::sync_channel(1);
    {
        let task = jobs.run(end, move || {
            started.send(()).expect("通知工作進入");
            hold.recv_timeout(Duration::from_secs(2)).expect("解除阻塞");
        });
        tokio::select! {
            result = task => assert!(result.is_ok(), "不應在解除阻塞前結束"),
            entered = wait => entered.expect("工作應已進入"),
        }
    }
    assert!(matches!(
        jobs.run(end, || ()).await,
        Err(RuntimeError::Capacity)
    ));
    release.send(()).expect("工作應仍受管理");
    jobs.drain(end).await?;
    assert!(matches!(
        jobs.run(end, || ()).await,
        Err(RuntimeError::Closed)
    ));
    Ok(())
}

#[tokio::test]
async fn drain_rejects_new_jobs_after_deadline_even_if_worker_still_runs()
-> Result<(), RuntimeError> {
    let jobs = Blocking::new(1)?;
    let end = Instant::now() + Duration::from_secs(3);
    let (enter, receive) = oneshot::channel();
    let (release, wait) = mpsc::sync_channel(1);
    let job = jobs.run(end, move || {
        enter.send(()).expect("通知工作已開始");
        wait.recv_timeout(Duration::from_secs(2))
            .expect("有界釋放工作");
    });
    tokio::pin!(job);
    tokio::select! {
        entered = receive => entered.expect("工作必須先開始"),
        done = &mut job => assert!(done.is_ok(), "工作不可提早完成"),
    }
    assert!(matches!(
        jobs.drain(Instant::now()).await,
        Err(RuntimeError::ResultUnknown)
    ));
    assert!(matches!(
        jobs.run(end, || ()).await,
        Err(RuntimeError::Closed)
    ));
    release.send(()).expect("工作仍保有通道");
    job.await
}

#[tokio::test]
async fn expired_work_never_runs_and_uncertain_work_requires_verification()
-> Result<(), RuntimeError> {
    let jobs = Blocking::new(1)?;
    let (send, receive) = mpsc::channel();
    let outcome = jobs.run(Instant::now(), move || send.send(())).await;
    assert!(matches!(outcome, Err(RuntimeError::Timeout(..))));
    assert!(receive.try_recv().is_err());
    let unknown = RuntimeError::ResultUnknown.metadata();
    assert_eq!(unknown.category(), ErrorCategory::ResultUnknown);
    assert_eq!(unknown.retry(), Retry::VerifyFirst);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_rejects_a_worker_reaped_only_after_expiry() -> Result<(), RuntimeError> {
    let jobs = Blocking::new(1)?;
    let (sent, received) = oneshot::channel();
    let completed = jobs
        .tasks
        .lock()
        .expect("工作鎖")
        .as_mut()
        .expect("工作集合")
        .spawn(async move { sent.send(()).expect("通知工作完成") });
    received.await.expect("收到完成訊號");
    assert!(completed.is_finished());
    let end = Clock::now().into_std();
    assert!(matches!(
        jobs.drain(end).await,
        Err(RuntimeError::ResultUnknown)
    ));
    assert!(matches!(
        jobs.run(end, || ()).await,
        Err(RuntimeError::Closed)
    ));
    Ok(())
}
