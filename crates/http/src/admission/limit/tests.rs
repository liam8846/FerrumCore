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
    assert!(limits.source(local(), &original, old).is_ok());
    assert!(limits.source(local(), &reduced, next).is_ok());
    tokio::time::advance(Duration::from_millis(100)).await;
    assert_eq!(
        limits.source(local(), &original, old),
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    for preflight in [true, false] {
        assert!(limits.shared(&reduced, next, preflight).is_ok());
        tokio::time::advance(Duration::from_millis(100)).await;
        assert_eq!(
            limits.shared(&original, old, preflight),
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
    }
}

proptest! {
    #[test]
    fn bounded_index_tracks_each_bucket_once(inputs in prop::collection::vec((0u8..16, 0u64..2000),1..150)) {
        let stats = RateLimitStats::default();
        let mut shard = Shard {
            quota: Quota {generation: GenerationId::FIRST, rate: 1, burst: 3},
            idle: Duration::from_secs(1), capacity: 8,
            buckets: HashMap::new(), oldest: BTreeSet::new(),
        };
        let mut now = Instant::now();
        for (id, delay) in inputs {
            now += Duration::from_millis(delay);
            let _ = shard.take(IpAddr::from([192,0,2,id]), now, &stats);
            prop_assert!(shard.buckets.len() <= shard.capacity);
            prop_assert_eq!(shard.buckets.len(), shard.oldest.len());
            prop_assert_eq!(shard.buckets.len(), stats.sources());
            for (ip,bucket) in &shard.buckets {
                prop_assert!(shard.oldest.contains(&(bucket.last,*ip)));
                prop_assert!((0.0..=3.0).contains(&bucket.tokens));
            }
        }
    }
}
