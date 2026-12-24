use super::*;

#[tokio::test(start_paused = true)]
async fn denial_floor_respects_parent_deadline_and_elapsed_work() {
    for (elapsed, deadline, expected) in [(18, 100, 50), (23, 100, 50), (10, 30, 30), (55, 100, 55)]
    {
        let start = tokio::time::Instant::now();
        tokio::time::advance(Duration::from_millis(elapsed)).await;
        pace_denial(start, start.into_std() + Duration::from_millis(deadline)).await;
        assert_eq!(start.elapsed(), Duration::from_millis(expected));
    }
}

#[tokio::test]
async fn only_positive_commit_evidence_resolves_an_unknown_write() {
    let parent = Instant::now() + Duration::from_secs(10);
    assert_eq!(
        parent.duration_since(mutation_deadline(parent)),
        Duration::from_millis(500)
    );
    assert!(verify_commit(parent, async { Ok(true) }).await.is_ok());
    for result in [
        Ok(false),
        Err(AuthError::Unavailable),
        Err(AuthError::ResultUnknown),
    ] {
        assert_eq!(
            verify_commit(parent, async { result }).await,
            Err(AuthError::ResultUnknown)
        );
    }
    assert_eq!(
        verify_commit(Instant::now(), async { Ok(true) }).await,
        Err(AuthError::ResultUnknown)
    );
}
