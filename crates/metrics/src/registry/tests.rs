use super::*;
use crate::Requests;

fn simple() -> Definition {
    Definition {
        name: "ferrum_tests_events_total",
        owner: "tests",
        description: "測試事件",
        kind: Kind::Count,
        labels: Labels::None,
        budget: 1,
    }
}

#[test]
fn cleanup_gauges_have_explicit_units_and_no_labels() {
    for name in [
        "ferrum_tests_duration_microseconds",
        "ferrum_tests_streak_batches",
    ] {
        let gauge = Definition {
            name,
            kind: Kind::Gauge,
            ..simple()
        };
        assert_eq!(gauge.cost(), Ok(1));
        assert_eq!(
            Definition {
                labels: Labels::StatusClass,
                ..gauge
            }
            .cost(),
            Err(MetricError::Invalid)
        );
        assert_eq!(
            Definition {
                name: "ferrum_tests_other",
                ..gauge
            }
            .cost(),
            Err(MetricError::Invalid)
        );
    }
}

#[test]
fn rejection_is_atomic_and_preserves_the_budget() -> Result<(), MetricError> {
    for maximum in [0, 4097, usize::MAX] {
        assert!(matches!(Registry::new(maximum), Err(MetricError::Budget)));
    }
    let mut registry = Registry::new(25)?;
    assert_eq!(
        registry.register(&[simple(), simple()]),
        Err(MetricError::Duplicate)
    );
    assert_eq!(registry.series(), 0);
    registry.register(Requests::definitions())?;
    assert_eq!(registry.series(), 25);
    assert_eq!(registry.register(&[simple()]), Err(MetricError::Budget));
    assert_eq!(registry.series(), 25);
    assert_eq!(
        registry.register(Requests::definitions()),
        Err(MetricError::Duplicate)
    );
    let mut insufficient = Registry::new(24)?;
    assert_eq!(
        insufficient.register(Requests::definitions()),
        Err(MetricError::Budget)
    );
    assert_eq!(insufficient.series(), 0);
    Ok(())
}

#[test]
fn invalid_names_units_and_unordered_histograms_are_rejected() {
    for name in [
        "not_prefixed",
        "ferrum_tests_distinct",
        "ferrum_tests__total",
        "ferrum_tests_@_total",
        "ferrum_OTHER_count_total",
        "ferrum_user_events_total",
    ] {
        assert_eq!(
            Definition { name, ..simple() }.cost(),
            Err(MetricError::Invalid)
        );
    }
    assert_eq!(
        Definition {
            description: "",
            ..simple()
        }
        .cost(),
        Err(MetricError::Invalid)
    );
    assert_eq!(
        Definition {
            labels: Labels::StatusClass,
            ..simple()
        }
        .cost(),
        Err(MetricError::Budget)
    );
    for bounds in [&[][..], &[5, 1], &[0, 1], &[1, 1], &[1; 33]] {
        let d = Definition {
            name: "ferrum_tests_latency_seconds",
            kind: Kind::Seconds(bounds),
            ..simple()
        };
        assert_eq!(d.cost(), Err(MetricError::Invalid));
    }
    let combined = Definition {
        name: "ferrum_tests_latency_seconds",
        kind: Kind::Seconds(&[1, 5]),
        labels: Labels::StatusClass,
        budget: 30,
        ..simple()
    };
    assert_eq!(combined.cost(), Ok(30));
    for error in [
        MetricError::Duplicate,
        MetricError::Invalid,
        MetricError::Budget,
    ] {
        assert_eq!(error.metadata().retry(), Retry::Never);
    }
}
