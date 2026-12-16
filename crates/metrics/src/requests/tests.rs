use super::*;

#[test]
fn every_status_maps_to_a_fixed_class() {
    assert_eq!(class(None), "cancelled");
    for status in 0..=u16::MAX {
        let label = class(Some(status));
        assert!(Labels::CLASSES.contains(&label));
        if !(200..600).contains(&status) {
            assert_eq!(label, "other");
        }
    }
    assert_eq!(class(Some(200)), "2xx");
    assert_eq!(class(Some(399)), "3xx");
    assert_eq!(class(Some(429)), "4xx");
    assert_eq!(class(Some(503)), "5xx");
}

#[test]
fn one_recorder_binding_per_registry() -> Result<(), MetricError> {
    let mut registry = Registry::new(128)?;
    let requests = Requests::bind(&mut registry, &metrics::NoopRecorder)?;
    requests.started();
    requests.finished(None, Duration::from_secs(1));
    assert!(matches!(
        Requests::bind(&mut registry, &metrics::NoopRecorder),
        Err(MetricError::Duplicate)
    ));
    Ok(())
}
