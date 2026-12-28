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

#[test]
fn session_http_attach_coexists_with_other_module_configurers_and_maintenance() {
    let app = ferrum_http::Application::default()
        .configure(|app, _, _| Ok(app))
        .expect("前置組態器");
    let app = crate::SessionHttp::attach(app, None).expect("認證模組共存");
    let app = app.configure(|app, _, _| Ok(app)).expect("後置組態器");
    let app = app
        .maintenance(|mut stop| async move {
            let _ = stop.changed().await;
            Ok(())
        })
        .expect("其他模組維護工作");
    let app = app
        .maintenance(|mut stop| async move {
            let _ = stop.changed().await;
            Ok(())
        })
        .expect("第二個維護工作");
    assert_eq!(app.module_count(), 0);
}
