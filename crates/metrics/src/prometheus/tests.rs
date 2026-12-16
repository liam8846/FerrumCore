use super::*;

#[test]
fn output_has_fixed_cardinality_and_histogram_buckets() -> Result<(), MetricError> {
    let mut registry = Registry::new(32)?;
    let recorder = Prometheus::http(&mut registry)?;
    assert!(matches!(
        Prometheus::http(&mut registry),
        Err(MetricError::Duplicate)
    ));
    recorder.started();
    assert!(
        recorder
            .render()
            .contains("ferrum_http_requests_in_flight 1")
    );
    recorder.finished(None, Duration::from_secs(1));
    for code in 0..1024 {
        recorder.started();
        recorder.finished(Some(code), Duration::from_millis(5));
    }
    let snapshot = recorder.render();
    assert_eq!(
        snapshot
            .lines()
            .filter(|line| line.starts_with("ferrum_"))
            .count(),
        registry.series()
    );
    assert!(snapshot.contains("ferrum_http_requests_in_flight 0"));
    assert!(snapshot.contains("ferrum_http_requests_total{status_class=\"cancelled\"} 1"));
    assert!(snapshot.contains("ferrum_http_requests_total{status_class=\"4xx\"} 100"));
    assert!(snapshot.contains("ferrum_http_requests_total{status_class=\"other\"} 624"));
    assert!(snapshot.contains("ferrum_http_request_duration_seconds_count 1025"));
    assert!(snapshot.contains("ferrum_http_request_duration_seconds_bucket{le=\"0.005\"} 1024"));
    let next = recorder.render();
    let mut before: Vec<_> = snapshot.lines().collect();
    let mut after: Vec<_> = next.lines().collect();
    before.sort_unstable();
    after.sort_unstable();
    assert_eq!(before, after);
    Ok(())
}

#[test]
fn different_apps_do_not_share_counters() -> Result<(), MetricError> {
    let first = Prometheus::http(&mut Registry::new(25)?)?;
    let second = Prometheus::http(&mut Registry::new(25)?)?;
    first.started();
    first.finished(Some(200), Duration::from_millis(1));
    assert!(first.render().contains("status_class=\"2xx\"} 1"));
    assert!(second.render().contains("status_class=\"2xx\"} 0"));
    Ok(())
}
