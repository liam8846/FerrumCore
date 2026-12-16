use super::*;

#[test]
fn check_registration_is_bounded_unique_and_closed_after_start() -> Result<(), HealthError> {
    let mut health = Health::default();
    let mut check = database(true);
    check.timeout = Duration::ZERO;
    assert!(health.register(check).is_err());
    let mut check = database(false);
    check.ttl = Duration::from_secs(301);
    assert!(health.register(check).is_err());
    health.register(database(false))?;
    assert!(health.register(database(true)).is_err());
    health.start();
    assert_eq!(health.snapshot(Instant::now()).status(), Status::Degraded);
    let mut check = database(true);
    check.id = "new".parse().expect("識別碼");
    assert!(health.register(check).is_err());
    assert_eq!(
        HealthError.metadata().code().as_str(),
        "health.invalid_check"
    );
    Ok(())
}

fn database(required: bool) -> Check {
    Check {
        id: "db.read".parse().expect("合法識別"),
        owner: "user".parse().expect("合法模組"),
        required,
        timeout: Duration::from_secs(1),
        ttl: Duration::from_secs(2),
    }
}

#[test]
fn readiness_is_withdrawn_before_process_liveness() {
    let now = Instant::now();
    let mut health = Health::default();
    assert!(!health.snapshot(now).started());
    health.drain();
    assert!(!health.snapshot(now).started());
    assert!(health.snapshot(now).live());
    assert!(!health.snapshot(now).ready());
    let mut health = Health::default();
    health.start();
    assert!(health.snapshot(now).started());
    assert!(health.snapshot(now).ready());
    health.drain();
    health.start();
    assert!(health.snapshot(now).started());
    assert!(health.snapshot(now).live());
    assert!(!health.snapshot(now).ready());
    health.stop();
    health.drain();
    assert!(!health.snapshot(now).started());
    assert!(!health.snapshot(now).live());
}

#[test]
fn unavailable_optional_dependencies_only_degrade_status() -> Result<(), HealthError> {
    let now = Instant::now();
    let mut health = Health::default();
    let check = database(false);
    health.register(check.clone())?;
    assert!(health.register(check.clone()).is_err());
    health.start();
    health.record(&check.id, now, Duration::ZERO, false)?;
    assert!(health.snapshot(now).ready());
    assert_eq!(health.snapshot(now).status(), Status::Degraded);
    Ok(())
}

#[test]
fn missing_late_or_expired_results_never_imply_readiness() -> Result<(), HealthError> {
    let now = Instant::now();
    let mut health = Health::default();
    let check = database(true);
    health.register(check.clone())?;
    health.start();
    assert_eq!(health.snapshot(now).status(), Status::Unknown);
    health.record(
        &check.id,
        now,
        check.timeout + Duration::from_millis(1),
        true,
    )?;
    assert!(health.snapshot(now).live());
    assert_eq!(health.snapshot(now).status(), Status::Unhealthy);
    let fresh = now + Duration::from_secs(1);
    health.record(&check.id, fresh, check.timeout, true)?;
    health.record(&check.id, fresh, check.timeout, false)?;
    assert_eq!(health.snapshot(fresh).status(), Status::Unhealthy);
    health.record(&check.id, fresh, check.timeout, true)?;
    assert!(
        health
            .record(&check.id, now, Duration::ZERO, false)
            .is_err()
    );
    assert!(health.snapshot(fresh).ready());
    assert!(!health.snapshot(now).ready());
    assert!(!health.snapshot(fresh + check.ttl).ready());
    Ok(())
}

#[test]
fn live_registration_and_unregistration_support_hot_reload() -> Result<(), HealthError> {
    let now = Instant::now();
    let mut health = Health::default();
    health.start();
    let check = database(true);
    health.register_live(check.clone())?;
    assert_eq!(health.snapshot(now).status(), Status::Unknown);
    health.record(&check.id, now, Duration::ZERO, true)?;
    assert!(health.snapshot(now).ready());
    assert!(health.unregister(&check.id));
    assert!(!health.unregister(&check.id));
    health.stop();
    assert!(health.register_live(check).is_err());
    Ok(())
}
