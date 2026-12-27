use super::*;
use ferrum_error::{ErrorCategory, FerrumError, Retry};
use sqlx::postgres::PgConnectOptions;

#[tokio::test]
async fn expired_and_saturated_calls_do_not_wait_for_the_driver() -> Result<(), PostgresError> {
    let time = Duration::from_secs(1);
    let database = Database {
        role: Role::Service,
        budget: PoolBudget::new(1, 0, time, time)?,
        instances: 1,
        admissions: Semaphore::new(0),
        pool: PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new_without_pgpass()),
        connect_error: Arc::new(Mutex::new(None)),
    };
    assert_eq!(
        database.checkout(Instant::now()).await.err(),
        Some(Failure::Timeout.into())
    );
    assert_eq!(
        database.checkout(database.deadline()).await.err(),
        Some(Failure::Saturated.into())
    );
    let expired = Instant::now().into_std();
    assert_eq!(
        database
            .compatible_until(&ferrum_migration::Plan::new([])?, expired)
            .await,
        Err(Failure::Timeout.into())
    );
    assert_eq!(
        database.close_until(expired).await,
        Err(Failure::Timeout.into())
    );
    assert!(database.admissions.is_closed());
    let unknown = PostgresError::CloseUnknown.metadata();
    assert_eq!(unknown.category(), ErrorCategory::ResultUnknown);
    assert_eq!(unknown.retry(), Retry::VerifyFirst);
    database.close().await
}
