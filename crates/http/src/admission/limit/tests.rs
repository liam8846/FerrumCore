use super::*;
use crate::fixtures::{local, settings};
use proptest::prelude::*;

#[tokio::test(start_paused = true)]
async fn stale_generation_cannot_restore_previous_limits() {
    let original = settings("");
    let reduced = settings(
        "[http]\nper_ip_burst=1\nrate_limit_per_sec=1\nrate_limit_burst=1\npreflight_burst=1\npreflight_rate_per_sec=1",
    );
    let limits = Limits::new(&original, Arc::default());
    let old = GenerationId::FIRST;
    let next = old.next().expect("下一世代");
    assert!(
        limits
            .source(local(), &original, old, Instant::now())
            .is_ok()
    );
    assert!(
        limits
            .source(local(), &reduced, next, Instant::now())
            .is_ok()
    );
    tokio::time::advance(Duration::from_millis(100)).await;
    assert_eq!(
        limits.source(local(), &original, old, Instant::now()),
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    for preflight in [true, false] {
        assert!(
            limits
                .shared(&reduced, next, preflight, Instant::now())
                .is_ok()
        );
        tokio::time::advance(Duration::from_millis(100)).await;
        assert_eq!(
            limits.shared(&original, old, preflight, Instant::now()),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
    }
}

proptest! {
    #[test]
    fn reclaim_time_never_rounds_down(rate in 1u32..100_001, burst in 1u32..100_001) {
        let quota = Quota { generation: GenerationId::FIRST, rate, burst };
        let now = Instant::now();
        let bucket = Bucket::full(now, Quota { generation: GenerationId::FIRST, rate, burst: 0 }, Duration::ZERO);
        let ready = bucket.reclaim_at(quota, Duration::ZERO);
        let full = Duration::from_secs(burst.into());
        prop_assert_eq!(bucket.balance(ready, quota), full);
        prop_assert!(bucket.balance(ready - Duration::from_nanos(1), quota) < full);
    }

    #[test]
    fn refill_uses_each_rate_only_for_its_own_interval(
        before in 0u64..5000, after in 0u64..5000,
        old_rate in 1u32..100, new_rate in 1u32..100,
        old_burst in 1u32..100, new_burst in 1u32..100,
    ) {
        let old = Quota { generation: GenerationId::FIRST, rate: old_rate, burst: old_burst };
        let next = Quota { generation: old.generation.next().expect("下一世代"), rate: new_rate, burst: new_burst };
        let start = Instant::now();
        let mut bucket = Bucket::full(start, Quota { generation: GenerationId::FIRST, rate: old_rate, burst: 0 }, Duration::ZERO);
        let switch = start + Duration::from_millis(before);
        bucket.switch(switch, old, next, Duration::ZERO);
        let expected = (before * u64::from(old_rate)).min(u64::from(old_burst) * 1000)
            + after * u64::from(new_rate);
        let end = switch + Duration::from_millis(after);
        prop_assert_eq!(bucket.balance(end, next), Duration::from_millis(expected.min(u64::from(new_burst)*1000)));
        prop_assert_eq!(bucket.last, start);
    }

    #[test]
    fn bounded_index_tracks_each_bucket_once(inputs in prop::collection::vec((0u8..16, 0u64..2000),1..150)) {
        let stats = RateLimitStats::default();
        let mut shard = Shard {
            quota: Quota {generation: GenerationId::FIRST, rate: 1, burst: 3},
            idle: Duration::from_secs(1), capacity: 8,
            buckets: HashMap::new(), reclaim: BTreeSet::new(),
        };
        let mut now = Instant::now();
        for (id, delay) in inputs {
            now += Duration::from_millis(delay);
            let _ = shard.take(IpAddr::from([192,0,2,id]), now, &stats);
            prop_assert!(shard.buckets.len() <= shard.capacity);
            prop_assert_eq!(shard.buckets.len(), shard.reclaim.len());
            prop_assert_eq!(shard.buckets.len(), stats.sources());
            for (ip,bucket) in &shard.buckets {
                let ready = bucket.reclaim_at(shard.quota, shard.idle);
                prop_assert!(shard.reclaim.contains(&(ready,*ip)));
                prop_assert!(ready >= bucket.last + shard.idle);
                prop_assert_eq!(bucket.balance(ready, shard.quota), Duration::from_secs(3));
                prop_assert!(bucket.credit <= Duration::from_secs(3));
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn younger_full_source_is_reclaimed_before_older_indebted_source() {
    let config = |idle, rate| {
        settings(&format!(
            "[http]\nper_ip_capacity=2\nper_ip_idle_secs={idle}\nper_ip_rate_per_sec={rate}\nper_ip_burst=8"
        ))
    };
    let old = config(10, 1);
    let limits = Limits::new(&old, Arc::default());
    let first = GenerationId::FIRST;
    let start = Instant::now();
    for _ in 0..8 {
        assert!(limits.source(local(), &old, first, start).is_ok());
    }
    tokio::time::advance(Duration::from_millis(100)).await;
    assert!(
        limits
            .source(IpAddr::from([192, 0, 2, 1]), &old, first, start)
            .is_ok()
    );
    let next = first.next().expect("下一世代");
    let shorter = config(1, 1);
    let at = Instant::now();
    limits.publish(&shorter, next, at);
    let new = IpAddr::from([192, 0, 2, 2]);
    tokio::time::advance(Duration::from_millis(999)).await;
    assert_eq!(
        limits.source(new, &shorter, next, at),
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(limits.source(new, &shorter, next, at).is_ok());
    assert!(limits.source(local(), &shorter, next, at).is_ok());
    assert_eq!(
        limits.source(local(), &shorter, next, at),
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    assert_eq!(limits.stats.sources(), 2);
}

#[test]
fn full_shards_rebuild_one_reclaim_entry_per_source_on_reload() {
    for capacity in [512, 2048, 8192, 32768] {
        let stats = RateLimitStats::default();
        let mut shard = Shard {
            capacity,
            quota: Quota {
                generation: GenerationId::FIRST,
                rate: 16,
                burst: 32,
            },
            idle: Duration::from_secs(300),
            buckets: HashMap::new(),
            reclaim: BTreeSet::new(),
        };
        let now = Instant::now();
        for n in 0..capacity {
            let ip = IpAddr::from(u32::try_from(n).expect("測試位址").to_be_bytes());
            assert!(shard.take(ip, now, &stats).is_ok());
        }
        let mut durations = Vec::new();
        for n in 0..10 {
            let quota = Quota {
                generation: shard.quota.generation.next().expect("新世代"),
                rate: 8 + n,
                burst: 32,
            };
            let begin = std::time::Instant::now();
            shard.switch(now, quota, shard.idle);
            durations.push(begin.elapsed());
            assert_eq!(shard.reclaim.len(), capacity);
            assert_eq!(stats.sources(), capacity);
        }
        durations.sort_unstable();
        eprintln!(
            "shard={capacity} reload median={:?} max={:?}",
            durations.get(5),
            durations.last()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn login_capacity_rejects_new_sources_until_the_idle_boundary() {
    let limit = LoginLimit::default();
    let client = |n: u32| {
        crate::policy::resolve_client(IpAddr::from(n.to_be_bytes()), &Default::default(), &[])
    };
    for n in 1..=16_384 {
        assert!(limit.admit(client(n)).is_ok());
    }
    assert_eq!(limit.stats().sources(), 16_384);
    tokio::time::advance(Duration::from_secs(59)).await;
    assert!(limit.admit(client(16_385)).is_err());
    assert_eq!(limit.stats().capacity(), 1);
    assert!(limit.admit(client(1)).is_ok());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(limit.admit(client(16_385)).is_ok());
    assert!(limit.stats().sources() <= 16_384);
}

#[tokio::test(start_paused = true)]
async fn login_budget_is_isolated_and_bounded_over_a_minute() {
    let limits = LoginLimit::default();
    let client = |ip| crate::policy::resolve_client(ip, &Default::default(), &[]);
    let source = client(local());
    for _ in 0..5 {
        assert!(limits.admit(source).is_ok());
    }
    assert!(limits.admit(source).is_err());
    assert!(limits.admit(client(IpAddr::from([192, 0, 2, 2]))).is_ok());
    let mut accepted = 5;
    for tick in 1..600 {
        tokio::time::advance(Duration::from_millis(100)).await;
        let admitted = limits.admit(source).is_ok();
        assert_eq!(admitted, tick % 10 == 0);
        if admitted {
            accepted += 1;
            assert!(accepted <= 5 + tick / 10);
        }
    }
    assert_eq!(accepted, 64);
    assert_eq!(limits.stats().sources(), 2);
    eprintln!(
        "login burst=5 accepted_in_60s={accepted} per_ip={}",
        limits.stats().per_ip()
    );
}

#[tokio::test(start_paused = true)]
async fn reload_settles_shared_and_preflight_credit_at_the_previous_rate() {
    let old = Quota {
        generation: GenerationId::FIRST,
        rate: 1,
        burst: 2,
    };
    let fast = Quota {
        generation: old.generation.next().expect("新世代"),
        rate: 10,
        burst: 5,
    };
    let mut shared = Shared::new(old).into_inner().expect("共用桶");
    assert!(shared.take(old, Instant::now()));
    assert!(shared.take(old, Instant::now()));
    tokio::time::advance(Duration::from_millis(500)).await;
    assert!(!shared.take(fast, Instant::now()));
    tokio::time::advance(Duration::from_millis(50)).await;
    assert!(shared.take(old, Instant::now()));
    tokio::time::advance(Duration::from_millis(200)).await;
    let slow = Quota {
        generation: fast.generation.next().expect("新世代"),
        ..old
    };
    assert!(shared.take(slow, Instant::now()));
    assert!(shared.take(slow, Instant::now()));
    assert!(!shared.take(fast, Instant::now()));
}

#[tokio::test(start_paused = true)]
async fn shard_switch_settles_idle_sources_without_resetting_activity() {
    let old = settings("[http]\nper_ip_capacity=2\nper_ip_rate_per_sec=1\nper_ip_burst=1");
    let new = settings("[http]\nper_ip_capacity=2\nper_ip_rate_per_sec=10\nper_ip_burst=5");
    let limits = Limits::new(&old, Arc::default());
    let first = GenerationId::FIRST;
    let next = first.next().expect("新世代");
    let other = IpAddr::from([192, 0, 2, 1]);
    assert!(limits.source(local(), &old, first, Instant::now()).is_ok());
    assert!(limits.source(other, &old, first, Instant::now()).is_ok());
    tokio::time::advance(Duration::from_millis(500)).await;
    assert_eq!(
        limits.source(local(), &new, next, Instant::now()),
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    tokio::time::advance(Duration::from_millis(49)).await;
    assert_eq!(
        limits.source(other, &old, first, Instant::now()),
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(limits.source(other, &new, next, Instant::now()).is_ok());
    tokio::time::advance(old.per_ip_idle()).await;
    assert!(
        limits
            .source(IpAddr::from([192, 0, 2, 2]), &new, next, Instant::now())
            .is_ok()
    );
}
