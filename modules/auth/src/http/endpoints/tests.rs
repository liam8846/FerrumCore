use super::*;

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
