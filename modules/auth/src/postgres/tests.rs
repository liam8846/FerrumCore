use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn database_ids_round_trip_only_in_the_positive_signed_range(value in any::<i64>()) {
        if value > 0 {
            prop_assert_eq!(positive(value).and_then(number), Ok(value));
        } else {
            prop_assert_eq!(positive(value), Err(AuthError::InvalidRecord));
        }
    }

    #[test]
    fn permission_parser_matches_storage_constraints(chars in prop::collection::vec(prop::sample::select(vec!['a', 'z', '0', '9', '_', '-', '.', '/', 'Z']), 0..71)) {
        let raw:String=chars.into_iter().collect();
        let valid = raw.len() <= 64 && raw.starts_with(|c:char|c.is_ascii_lowercase())
            && !raw.contains('/') && raw.to_ascii_lowercase() == raw;
        prop_assert_eq!(raw.parse::<Permission>().is_ok(),valid);
    }
}

#[tokio::test(start_paused = true)]
async fn skipped_batch_does_not_report_deletion_or_success() -> Result<(), AuthError> {
    let stats = CleanupStats::default();
    schedule_cleanup(
        tokio::time::sleep(Duration::from_millis(2500)),
        &stats,
        || std::future::ready(cleanup_outcome(false, Ok(None))),
        || std::future::ready(None),
    )
    .await?;
    assert_eq!((stats.runs(), stats.contended()), (2, 2));
    assert_eq!(
        (
            stats.failures(),
            stats.last_success(),
            stats.deleted(),
            stats.backoff()
        ),
        (0, 0, 0, 0)
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn fatal_cleanup_errors_stop_and_preserve_the_cause() {
    for error in [AuthError::Configuration, AuthError::ResultUnknown] {
        let stats = CleanupStats::default();
        assert_eq!(
            schedule_cleanup(
                std::future::pending(),
                &stats,
                || std::future::ready(Err(error)),
                || std::future::ready(None)
            )
            .await,
            Err(error)
        );
        assert_eq!(
            (stats.runs(), stats.failures(), stats.deferred()),
            (1, 1, 0)
        );
        assert_eq!(
            stats.unknown(),
            u64::from(error == AuthError::ResultUnknown)
        );
        assert_eq!(
            stats.configuration(),
            u64::from(error == AuthError::Configuration)
        );
    }
}

#[test]
fn cleanup_never_resubmits_a_possible_write() {
    for error in [AuthError::ResultUnknown, AuthError::Unavailable] {
        assert!(matches!(
            cleanup_outcome(false, Err(error)),
            Ok(Cleanup::Deferred)
        ));
        assert!(matches!(cleanup_outcome(true, Err(error)), Err(e) if e == error));
    }
    assert!(matches!(
        cleanup_outcome(false, Err(AuthError::Denied)),
        Err(AuthError::Denied)
    ));
}

#[tokio::test(start_paused = true)]
async fn cleanup_backoff_is_capped_resets_and_stops_during_wait() -> Result<(), AuthError> {
    let start = tokio::time::Instant::now();
    let mut attempts = Vec::new();
    let stats = CleanupStats::default();
    schedule_cleanup(
        tokio::time::sleep(Duration::from_secs(95)),
        &stats,
        || {
            attempts.push(start.elapsed().as_secs());
            std::future::ready(Ok(if attempts.len() == 7 {
                Cleanup::Completed(Batch {
                    deleted: 12,
                    ..Batch::default()
                })
            } else {
                Cleanup::Deferred
            }))
        },
        || std::future::ready(Some(Duration::ZERO)),
    )
    .await?;
    assert_eq!(
        (
            stats.runs(),
            stats.deferred(),
            stats.deleted(),
            stats.failures(),
            stats.backoff()
        ),
        (9, 8, 12, 0, 4)
    );
    assert!(stats.last_success() > 0);
    assert_eq!(attempts, [1, 3, 7, 15, 31, 61, 91, 92, 94]);
    Ok(())
}

#[test]
fn committed_batch_publishes_lag_and_resets_full_streak() {
    let stats = CleanupStats::default();
    for n in 1..=2 {
        stats.success(
            Batch {
                deleted: 128,
                full: true,
            },
            Duration::from_millis(9),
        );
        stats.observe(Some(Duration::from_secs(37)));
        stats.skip();
        assert_eq!(stats.full_streak(), n);
        assert_eq!(stats.oldest_overdue_seconds(), 37);
        assert_eq!(stats.last_duration_micros(), 9000);
    }
    stats.success(Batch::default(), Duration::from_millis(1));
    stats.observe(Some(Duration::ZERO));
    assert_eq!(
        (
            stats.full_streak(),
            stats.oldest_overdue_seconds(),
            stats.deleted()
        ),
        (0, 0, 256)
    );
}

#[tokio::test(start_paused = true)]
async fn failed_sample_preserves_committed_batches_and_last_observation() -> Result<(), AuthError> {
    let stats = CleanupStats::default();
    let mut samples = 0;
    schedule_cleanup(
        tokio::time::sleep(Duration::from_millis(12500)),
        &stats,
        || {
            std::future::ready(Ok(Cleanup::Completed(Batch {
                deleted: 1,
                full: false,
            })))
        },
        || {
            samples += 1;
            std::future::ready((samples == 1).then_some(Duration::from_secs(7)))
        },
    )
    .await?;
    assert_eq!((stats.deleted(), stats.failures(), samples), (12, 0, 2));
    assert_eq!(
        (stats.oldest_overdue_seconds(), stats.sample_failures()),
        (7, 1)
    );
    assert!(stats.sampled_at() > 0);
    Ok(())
}
