use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Reader;
use crate::fixtures::*;

use super::*;

#[derive(Default)]
struct Driver {
    events: Mutex<Vec<String>>,
    fail: Option<&'static str>,
    block: Option<&'static str>,
    fail_stop: AtomicBool,
    block_stop: AtomicBool,
}

impl Driver {
    fn record(&self, event: String) {
        self.events.lock().expect("測試事件鎖不應中毒").push(event);
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().expect("測試事件鎖不應中毒").clone()
    }
}

impl Lifecycle for Driver {
    type Instance = ModuleId;
    type Error = io::Error;

    async fn prepare(
        &self,
        module: &ModuleId,
        context: Preparation<'_, ModuleId>,
    ) -> Result<ModuleId, io::Error> {
        self.record(format!("+{module}@{}", context.generation().get()));
        if self.block == Some(module.as_str()) {
            std::future::pending::<()>().await;
        }
        if self.fail == Some(module.as_str()) {
            return Err(io::Error::other("sensitive fixture"));
        }
        if module.as_str() == "auth" {
            let key = "account".parse().expect("能力識別");
            let selected = context.providers(&key).expect("已注入帳號能力");
            assert_eq!(selected.len(), 1);
            assert!(
                selected
                    .iter()
                    .all(|id| matches!(id.as_str(), "user" | "other"))
            );
        }
        let unknown = "unknown".parse().expect("能力識別");
        assert!(context.providers(&unknown).is_err());
        Ok(module.clone())
    }

    async fn stop(&self, id: &ModuleId, instance: &mut ModuleId) -> Result<(), io::Error> {
        assert_eq!(id, instance);
        self.record(format!("-{id}"));
        if self.block_stop.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.fail_stop.swap(false, Ordering::SeqCst) {
            return Err(io::Error::other("cleanup failed"));
        }
        Ok(())
    }
}

fn budget() -> Budget {
    Budget::new(Duration::from_secs(1), Duration::from_secs(2), 10).expect("測試期限在預算內")
}

fn runtime(driver: Driver) -> Runtime<Driver, u8> {
    Runtime::new(chain(), driver, budget())
}

fn rev(n: u64) -> NonZeroU64 {
    NonZeroU64::new(n).expect("測試版本由一開始")
}

fn full() -> Selection {
    enabled(&["api", "auth", "user"])
}

#[tokio::test(start_paused = true)]
async fn earlier_parent_prevents_publication_and_does_not_shorten_future_budgets()
-> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let early = Instant::now().into_std();
    let limit = budget()
        .prepare_before(early)
        .prepare_before(early + Duration::from_secs(3));
    let result = rt.apply(rev(1), &full(), 1, limit).await;
    assert!(matches!(
        result,
        Err(RuntimeError::Timeout(Phase::Prepare, _))
    ));
    assert!(rt.driver.events().is_empty());
    assert!(rt.reader().acquire().is_err());
    let first = rt.apply(rev(2), &full(), 2, budget()).await?;
    assert!(first.published);
    assert!(matches!(
        rt.apply(rev(3), &full(), 2, limit).await,
        Err(RuntimeError::Timeout(Phase::Prepare, _))
    ));
    assert_eq!(rt.reader().acquire()?.generation(), first.generation);
    let next = budget().prepare_before(early + Duration::from_millis(40));
    assert!(!rt.apply(rev(3), &full(), 2, next).await?.published);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn adding_consumers_reuses_the_existing_provider() -> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let _initial = rt.apply(rev(1), &enabled(&["user"]), 1, budget()).await?;
    let reader = rt.reader();
    let subscriber = reader.clone();
    let updated = rt.apply(rev(2), &full(), 2, budget()).await?;
    assert_eq!(updated.affected, BTreeSet::from([id("auth"), id("api")]));
    assert_eq!(rt.driver.events(), ["+user@1", "+auth@2", "+api@2"]);
    assert_eq!(subscriber.acquire()?.generation(), updated.generation);
    assert_eq!(reader.acquire()?.generation(), updated.generation);
    rt.shutdown().await?;
    assert_eq!(
        rt.driver.events(),
        ["+user@1", "+auth@2", "+api@2", "-api", "-auth", "-user"]
    );
    Ok(())
}

#[test]
fn budgets_reject_unbounded_work() {
    let min = Duration::from_millis(1);
    let max = Duration::from_secs(300);
    assert!(Budget::new(min, max, 256).is_ok());
    assert!(Budget::new(Duration::ZERO, min, 8).is_err());
    assert!(Budget::new(min, max + min, 8).is_err());
    assert!(Budget::new(min, min, 0).is_err());
    assert!(Budget::new(min, min, 257).is_err());
}

#[tokio::test(start_paused = true)]
async fn invalid_graph_never_reaches_preparation() {
    let mut rt = runtime(Driver::default());
    let reader = rt.reader();
    assert!(matches!(reader.acquire(), Err(RuntimeError::Closed)));
    let failure = rt.apply(rev(1), &enabled(&["auth"]), 1, budget()).await;
    assert!(matches!(failure, Err(RuntimeError::Missing(..))));
    assert!(rt.driver.events().is_empty());
    assert!(reader.acquire().is_err());
}

#[tokio::test(start_paused = true)]
async fn reverse_cleanup_preserves_the_current_generation_on_prepare_failure()
-> Result<(), RuntimeError> {
    let mut rt = runtime(Driver {
        fail: Some("api"),
        ..Driver::default()
    });
    let old = rt.apply(rev(1), &enabled(&["stable"]), 1, budget()).await?;
    let failure = rt
        .apply(rev(2), &full(), 2, budget())
        .await
        .expect_err("最後一個模組應失敗");
    assert!(matches!(
        failure,
        RuntimeError::Operation(_, Phase::Prepare, _)
    ));
    assert!(failure.source().is_some());
    assert!(!format!("{failure:?} {failure}").contains("sensitive"));
    assert_eq!(
        rt.driver.events(),
        [
            "+stable@1",
            "+user@2",
            "+auth@2",
            "+api@2",
            "-auth",
            "-user"
        ]
    );
    assert_eq!(rt.reader().acquire()?.generation(), old.generation);
    assert_eq!(*rt.reader().acquire()?.data(), 1);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn startup_timeout_releases_only_completed_instances() {
    let mut rt = runtime(Driver {
        block: Some("auth"),
        ..Driver::default()
    });
    let before = Instant::now();
    let failure = rt.apply(rev(1), &full(), 1, budget()).await;
    assert!(matches!(
        failure,
        Err(RuntimeError::Timeout(Phase::Prepare, _))
    ));
    assert_eq!(before.elapsed(), budget().prepare);
    assert_eq!(rt.driver.events(), ["+user@1", "+auth@1", "-user"]);
    assert!(rt.reader().acquire().is_err());
}

#[tokio::test(start_paused = true)]
async fn rollback_failure_stays_owned_until_explicit_recovery() -> Result<(), RuntimeError> {
    let mut rt = runtime(Driver {
        fail: Some("auth"),
        fail_stop: AtomicBool::new(true),
        ..Driver::default()
    });
    let failed = rt.apply(rev(1), &full(), 1, budget()).await;
    assert!(matches!(failed, Err(RuntimeError::Rollback(..))));
    assert!(matches!(
        rt.apply(rev(2), &full(), 1, budget()).await,
        Err(RuntimeError::PendingCleanup)
    ));
    rt.recover().await?;
    assert_eq!(rt.driver.events(), ["+user@1", "+auth@1", "-user", "-user"]);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn identical_or_stale_updates_cannot_restart_live_resources() -> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let initial = rt.apply(rev(1), &full(), 1, budget()).await?;
    assert!(initial.published);
    let same = rt.apply(rev(3), &full(), 1, budget()).await?;
    assert!(!same.published);
    assert_eq!(same.generation, initial.generation);
    assert!(matches!(
        rt.apply(rev(2), &full(), 2, budget()).await,
        Err(RuntimeError::Stale)
    ));
    assert_eq!(rt.driver.events(), ["+user@1", "+auth@1", "+api@1"]);
    rt.shutdown().await?;
    rt.shutdown().await?;
    assert_eq!(
        rt.driver.events(),
        ["+user@1", "+auth@1", "+api@1", "-api", "-auth", "-user"]
    );
    assert!(matches!(
        rt.apply(rev(4), &full(), 4, budget()).await,
        Err(RuntimeError::Closed)
    ));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn old_request_holds_a_consistent_snapshot_until_cooperative_cancellation()
-> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let reader = rt.reader();
    let first = rt.apply(rev(1), &full(), 5, budget()).await?;
    let mut old = reader.acquire()?;
    let next = enabled(&["other"]);
    let reload = rt.apply(rev(2), &next, 7, budget());
    let work = async {
        old.cancelled().await;
        assert_eq!(old.generation(), first.generation);
        assert_eq!(*old.data(), 5);
        assert_eq!(old.plan().order().len(), 3);
        let fresh = reader.acquire()?;
        assert_eq!(*fresh.data(), 7);
        assert_eq!(fresh.plan().order(), [id("other")]);
        drop(old);
        Ok::<(), RuntimeError>(())
    };
    let (outcome, result) = tokio::join!(reload, work);
    result?;
    assert!(outcome?.cleanup_error.is_none());
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn a_stuck_reader_blocks_more_reloads_but_not_the_new_generation() -> Result<(), RuntimeError>
{
    let mut rt = runtime(Driver::default());
    let _first = rt.apply(rev(1), &full(), 1, budget()).await?;
    let old = rt.reader().acquire()?;
    let switched = rt.apply(rev(2), &Selection::default(), 2, budget()).await?;
    assert!(matches!(
        switched.cleanup_error,
        Some(RuntimeError::Timeout(Phase::Drain, None))
    ));
    assert_eq!(*rt.reader().acquire()?.data(), 2);
    assert!(matches!(
        rt.apply(rev(3), &full(), 3, budget()).await,
        Err(RuntimeError::PendingCleanup)
    ));
    assert_eq!(rt.driver.events().len(), 3);
    drop(old);
    rt.recover().await?;
    assert_eq!(rt.driver.events().len(), 6);
    let fresh = rt.apply(rev(3), &full(), 3, budget()).await?;
    assert_eq!(fresh.generation.get(), 3);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn timed_out_shutdown_closes_admission_and_resumes_at_the_failed_step()
-> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let _initial = rt.apply(rev(1), &full(), 1, budget()).await?;
    rt.driver.block_stop.store(true, Ordering::SeqCst);
    let reader = rt.reader();
    let before = Instant::now();
    assert!(matches!(
        rt.shutdown().await,
        Err(RuntimeError::Timeout(Phase::Stop, _))
    ));
    assert_eq!(before.elapsed(), budget().drain);
    assert!(reader.acquire().is_err());
    rt.driver.block_stop.store(false, Ordering::SeqCst);
    rt.shutdown().await?;
    assert_eq!(
        rt.driver.events(),
        [
            "+user@1", "+auth@1", "+api@1", "-api", "-api", "-auth", "-user"
        ]
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn peak_budget_counts_old_and_new_generations_before_creating_resources()
-> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let _initial = rt.apply(rev(1), &full(), 1, budget()).await?;
    let mut limit = budget();
    limit.instances = 5;
    let next = enabled(&["api", "auth", "other"]);
    assert!(matches!(
        rt.apply(rev(2), &next, 2, limit).await,
        Err(RuntimeError::Capacity)
    ));
    assert_eq!(rt.driver.events().len(), 3);
    let changed = rt.apply(rev(3), &next, 2, budget()).await?;
    assert_eq!(changed.affected.len(), 4);
    assert_eq!(
        rt.driver.events(),
        [
            "+user@1", "+auth@1", "+api@1", "+other@2", "+auth@2", "+api@2", "-api", "-auth",
            "-user"
        ]
    );
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn cancelled_update_does_not_lose_ownership_of_prepared_modules() -> Result<(), RuntimeError>
{
    let mut rt = runtime(Driver {
        block: Some("auth"),
        ..Driver::default()
    });
    let result = tokio::time::timeout(
        Duration::from_millis(2),
        rt.apply(rev(1), &full(), 1, budget()),
    )
    .await;
    assert!(result.is_err());
    rt.recover().await?;
    assert_eq!(rt.driver.events(), ["+user@1", "+auth@1", "-user"]);
    rt.shutdown().await
}

#[tokio::test]
async fn readers_cannot_outlive_their_owner() -> Result<(), RuntimeError> {
    let reader: Reader<u8> = {
        let mut rt = runtime(Driver::default());
        let _initial = rt.apply(rev(1), &Selection::default(), 1, budget()).await?;
        rt.reader()
    };
    assert!(reader.acquire().is_err());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn shutdown_notifies_current_generation_even_with_pending_cleanup() -> Result<(), RuntimeError>
{
    let mut rt = runtime(Driver::default());
    let _first = rt.apply(rev(1), &full(), 1, budget()).await?;
    let stuck_old = rt.reader().acquire()?;
    let switched = rt.apply(rev(2), &enabled(&["other"]), 2, budget()).await?;
    assert!(switched.cleanup_error.is_some());
    let mut current = rt.reader().acquire()?;
    let shutdown_result = rt.shutdown().await;
    assert!(matches!(
        shutdown_result,
        Err(RuntimeError::Timeout(Phase::Drain, None))
    ));
    tokio::time::timeout(Duration::from_millis(1), current.cancelled())
        .await
        .expect("現行世代必須收到取消訊號");
    drop(current);
    drop(stuck_old);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn failed_validation_does_not_advance_revision() -> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let failure = rt.apply(rev(1), &enabled(&["auth"]), 1, budget()).await;
    assert!(matches!(failure, Err(RuntimeError::Missing(..))));
    let retry = rt.apply(rev(1), &enabled(&["user"]), 1, budget()).await?;
    assert!(retry.published);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn apply_with_exposes_instances_and_rebuilds_on_config_change() -> Result<(), RuntimeError> {
    let mut rt: Runtime<Driver, BTreeMap<ModuleId, Arc<ModuleId>>> =
        Runtime::new(chain(), Driver::default(), budget());
    let empty = BTreeSet::new();
    let first = rt
        .apply_with(rev(1), &full(), &empty, budget(), |_, instances| {
            Ok(instances.clone())
        })
        .await?;
    assert!(first.published);
    assert_eq!(rt.reader().acquire()?.data().len(), 3);
    let changed = BTreeSet::from([id("user")]);
    let second = rt
        .apply_with(rev(2), &full(), &changed, budget(), |_, instances| {
            Ok(instances.clone())
        })
        .await?;
    assert!(second.published);
    assert_eq!(
        second.affected,
        BTreeSet::from([id("user"), id("auth"), id("api")])
    );
    assert_eq!(
        rt.driver.events(),
        [
            "+user@1", "+auth@1", "+api@1", "+user@2", "+auth@2", "+api@2", "-api", "-auth",
            "-user"
        ]
    );
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_drops_expired_candidate_before_rolling_back_its_instances()
-> Result<(), RuntimeError> {
    let mut rt: Runtime<Driver, Arc<ModuleId>> = Runtime::new(chain(), Driver::default(), budget());
    let first = rt
        .apply(rev(1), &enabled(&["user"]), Arc::new(id("user")), budget())
        .await?;
    let other = id("other");
    let instance = Arc::new(other.clone());
    rt.cleanup.resources.push((other.clone(), instance.clone()));
    let next = Snapshot {
        id: first.generation.next().expect("下一世代"),
        published_at: Instant::now(),
        data: instance,
        plan: rt.registry.plan(&enabled(&["other"]))?,
        cancellation: watch::Sender::new(false),
    };
    let end = budget().prepare_before(Instant::now().into_std());
    let result = rt.finish_publish(next, BTreeSet::from([other]), end).await;
    assert!(
        matches!(result, Err(RuntimeError::Timeout(Phase::Prepare, None))),
        "{result:?}"
    );
    assert_eq!(rt.driver.events(), ["+user@1", "-other"]);
    assert!(rt.cleanup.resources.is_empty());
    assert_eq!(rt.reader().acquire()?.generation(), first.generation);
    rt.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_closes_admission_and_cancels_leases_even_if_already_expired()
-> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let _started = rt.apply(rev(1), &enabled(&["user"]), 1, budget()).await?;
    let mut lease = rt.reader().acquire()?;
    let start = Instant::now();
    let result = rt.shutdown_until(start.into_std()).await;
    assert!(matches!(
        result,
        Err(RuntimeError::Timeout(Phase::Drain, None))
    ));
    assert!(rt.reader().acquire().is_err());
    tokio::time::timeout_at(start, lease.cancelled())
        .await
        .expect("逾時時已發出取消");
    assert_eq!(Instant::now(), start);
    drop(lease);
    rt.shutdown().await?;
    assert_eq!(rt.driver.events(), ["+user@1", "-user"]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_cannot_extend_a_shorter_generation_budget() -> Result<(), RuntimeError> {
    let mut rt = runtime(Driver::default());
    let _started = rt.apply(rev(1), &enabled(&["user"]), 1, budget()).await?;
    let held = rt.reader().acquire()?;
    let start = Instant::now();
    let limit = start + Duration::from_secs(8);
    let done = rt.shutdown_until(limit.into_std()).await;
    assert!(matches!(
        done,
        Err(RuntimeError::Timeout(Phase::Drain, None))
    ));
    assert_eq!(Instant::now(), start + budget().drain);
    drop(held);
    rt.shutdown().await
}
