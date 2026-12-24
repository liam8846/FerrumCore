use super::*;

pub(super) async fn noop(store: &PostgresStore<'_>, key: u8) -> Result {
    let op = OperationId::generate()?;
    store.tracked(op).revoke(&digest(key), until()).await?;
    assert!(!store.committed(op, until()).await?);
    Ok(())
}

pub(super) async fn race(
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    noop(a, 99).await?;
    a.finish(owner, LoginDecision::Issue(digest(40)), until())
        .await?;
    let op = OperationId::generate()?;
    let tracked = b.tracked(op);
    let old = digest(40);
    let (rotation, logout) = tokio::join!(
        a.rotate(&old, digest(41), until()),
        tracked.revoke(&old, until())
    );
    logout?;
    assert!(matches!(rotation, Ok(_) | Err(AuthError::Denied)));
    assert!(a.committed(op, until()).await?);
    for key in [40, 41] {
        assert!(matches!(
            b.validate(&digest(key), until()).await,
            Err(AuthError::Denied)
        ));
        noop(a, key).await?;
    }
    Ok(())
}

pub(super) async fn retired(
    fixture: &Fixture<'_>,
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    a.finish(owner, LoginDecision::Issue(digest(42)), until())
        .await?;
    a.finish(owner, LoginDecision::Issue(digest(43)), until())
        .await?;
    a.rotate(&digest(43), digest(44), until()).await?;
    b.rotate(&digest(44), digest(45), until()).await?;
    assert!(matches!(
        a.rotate(&digest(43), digest(46), until()).await,
        Err(AuthError::Denied)
    ));
    assert_eq!(
        a.revoke_all(&digest(43), until()).await,
        Err(AuthError::Denied)
    );
    let mut admin = fixture.admin().await?;
    sqlx::query("UPDATE ferrum_auth.retired_tokens SET expires=now() WHERE digest=$1")
        .bind(digest(44).0.as_slice())
        .execute(&mut admin)
        .await?;
    noop(b, 44).await?;
    a.validate(&digest(45), until()).await?;
    let op = OperationId::generate()?;
    b.tracked(op).revoke(&digest(43), until()).await?;
    assert!(a.committed(op, until()).await?);
    assert!(matches!(
        a.validate(&digest(45), until()).await,
        Err(AuthError::Denied)
    ));
    a.validate(&digest(42), until()).await?;
    noop(b, 43).await?;
    Ok(())
}

pub(super) async fn rotation_capacity(
    fixture: &Fixture<'_>,
    store: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    let original = store
        .finish(owner, LoginDecision::Issue(digest(100)), until())
        .await?;
    for key in 100..164 {
        store.rotate(&digest(key), digest(key + 1), until()).await?;
    }
    let op = OperationId::generate()?;
    assert!(matches!(
        store
            .tracked(op)
            .rotate(&digest(164), digest(165), until())
            .await,
        Err(AuthError::Busy)
    ));
    assert!(!store.committed(op, until()).await?);
    let mut admin = fixture.admin().await?;
    sqlx::query("UPDATE ferrum_auth.retired_tokens SET expires=now() WHERE digest=$1")
        .bind(digest(100).0.as_slice())
        .execute(&mut admin)
        .await?;
    let rotated = store.rotate(&digest(164), digest(165), until()).await?;
    assert!(rotated.id == original.id);
    noop(store, 100).await?;
    store.validate(&digest(165), until()).await?;
    store.revoke(&digest(101), until()).await?;
    assert!(matches!(
        store.validate(&digest(165), until()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}
