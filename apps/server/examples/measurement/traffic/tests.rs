use super::*;

#[test]
fn percentile_rank_is_rounded_up_with_an_explicit_empty_case() {
    let report = percentiles((1..=1000).rev().collect());
    assert_eq!(report, json!({"p50":500,"p95":950,"p99":990,"p999":999}));
    assert_eq!(percentiles(Vec::new()).get("p99"), Some(&Value::Null));
    assert_eq!(percentiles(vec![42]).get("p95"), Some(&json!(42)));
}

#[test]
fn incomplete_measurements_are_never_successful() {
    let load = Load {
        samples: Vec::new(),
        time: Duration::from_secs(1),
    };
    assert!(!load.succeeded());
}
