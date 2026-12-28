use super::*;
use crate::{Password, PasswordService, login};
use proptest::prelude::*;
use secrecy::SecretString;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

#[derive(Default)]
struct Verifier(AtomicUsize);

impl PasswordService for Verifier {
    async fn hash(&self, _: Password, _: Instant) -> Result<PasswordRecord, AuthError> {
        Err(AuthError::Unavailable)
    }

    async fn verify(
        &self,
        candidate: Password,
        record: Option<PasswordRecord>,
        deadline: Instant,
    ) -> Result<bool, AuthError> {
        check(deadline)?;
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(record.is_some_and(|value| value.expose_secret() == candidate.expose_secret()))
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn digest(id: u8) -> SessionDigest {
    SessionDigest([id; 32])
}
fn name() -> LoginName {
    "Example".parse().expect("測試名稱")
}
fn record() -> PasswordRecord {
    PasswordRecord::try_from(SecretString::from("fixture")).expect("測試紀錄")
}
fn input(text: &str) -> Password {
    Password::try_from(SecretString::from(text)).expect("候選值")
}
fn time(db: &Memory, secs: u64) {
    db.state.lock().expect("測試儲存").now =
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs));
}
#[tokio::test]
async fn rotation_requires_a_whole_second_without_consuming_the_old_key() -> Result<(), AuthError> {
    for micros in [0, 1, 999_000, 1_000_000, 1_500_000] {
        let (db, owner) = setup().await?;
        let issued = issue(&db, owner, 1).await?;
        let now = issued.created + Duration::from_secs(43_200) - Duration::from_micros(micros);
        {
            let mut state = db.state.lock().expect("測試儲存");
            state.now = Some(now);
            state
                .sessions
                .get_mut(&digest(1))
                .expect("原憑證")
                .last_used = now;
        }
        let result = db.rotate(&digest(1), digest(2), deadline()).await;
        if micros >= 1_000_000 {
            assert_eq!(result?.cookie_age(now)?, Duration::from_secs(1));
        } else {
            assert!(matches!(result, Err(AuthError::Denied)));
            let state = db.state.lock().expect("測試儲存");
            assert!(state.sessions.contains_key(&digest(1)));
            assert!(!state.sessions.contains_key(&digest(2)));
            assert!(state.retired.is_empty());
        }
    }
    Ok(())
}

#[tokio::test]
async fn validation_coalesces_activity_but_rotation_always_refreshes_it() -> Result<(), AuthError> {
    let (db, owner) = setup().await?;
    let issued = issue(&db, owner, 1).await?;
    let epoch = issued.created;
    for (second, recorded) in [(59, 0), (60, 60), (119, 60)] {
        time(&db, second);
        let session = db.validate(&digest(1), deadline()).await?;
        assert_eq!(session.last_used, epoch + Duration::from_secs(recorded));
    }
    let rotated = db.rotate(&digest(1), digest(2), deadline()).await?;
    assert_eq!(rotated.last_used, epoch + Duration::from_secs(119));
    time(&db, 178);
    assert_eq!(
        db.validate(&digest(2), deadline()).await?.last_used,
        rotated.last_used
    );
    time(&db, 1919);
    assert!(matches!(
        db.validate(&digest(2), deadline()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}

#[tokio::test]
async fn retired_keys_only_revoke_their_session_within_the_bounded_window() -> Result<(), AuthError>
{
    let (db, owner) = setup().await?;
    issue(&db, owner, 0).await?;
    for n in 1..=64 {
        db.rotate(&digest(n - 1), digest(n), deadline()).await?;
    }
    assert!(matches!(
        db.rotate(&digest(64), digest(65), deadline()).await,
        Err(AuthError::Busy)
    ));
    assert!(matches!(
        db.validate(&digest(0), deadline()).await,
        Err(AuthError::Denied)
    ));
    assert!(matches!(
        db.revoke_all(&digest(0), deadline()).await,
        Err(AuthError::Denied)
    ));
    time(&db, 300);
    db.revoke(&digest(0), deadline()).await?;
    db.rotate(&digest(64), digest(65), deadline()).await?;
    db.revoke(&digest(64), deadline()).await?;
    assert!(matches!(
        db.validate(&digest(65), deadline()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}

async fn setup() -> Result<(Memory, AccountVersion), AuthError> {
    let db = Memory::default();
    time(&db, 0);
    let account = db.create(name(), record(), deadline()).await?;
    Ok((
        db,
        AccountVersion {
            account,
            revision: NonZeroU64::MIN,
        },
    ))
}
async fn issue(db: &Memory, version: AccountVersion, id: u8) -> Result<Session, AuthError> {
    db.finish(version, LoginDecision::Issue(digest(id)), deadline())
        .await
}

fn failures(db: &Memory, version: AccountVersion) -> FailureWindow {
    db.state
        .lock()
        .expect("測試狀態")
        .accounts
        .get(&version.account)
        .expect("測試帳號")
        .failures
}

#[tokio::test]
async fn login_denies_invalid_accounts_and_recovers_cooling_account() -> Result<(), AuthError> {
    let (db, version) = setup().await?;
    assert!(matches!(
        db.create("EXAMPLE".parse()?, record(), deadline()).await,
        Err(AuthError::Conflict)
    ));
    let service = Verifier::default();
    let attempt = |name: LoginName, password: Password| {
        let (db, service) = (&db, &service);
        async move { login(db, service, &name, password, digest(1), deadline()).await }
    };
    assert!(matches!(
        attempt("unknown".parse()?, input("fixture")).await,
        Err(AuthError::Denied)
    ));
    for _ in 0..5 {
        assert!(matches!(
            attempt(name(), input("wrong")).await,
            Err(AuthError::Denied)
        ));
    }
    let cooling = failures(&db, version);
    assert_eq!(cooling.failures, 5);
    assert!(cooling.blocked(SystemTime::UNIX_EPOCH));
    assert!(matches!(
        attempt(name(), input("wrong")).await,
        Err(AuthError::Denied)
    ));
    let unchanged = failures(&db, version);
    assert_eq!(unchanged.failures, cooling.failures);
    assert_eq!(unchanged.blocked_until, cooling.blocked_until);
    let signed = attempt(name(), input("fixture")).await?;
    assert!(signed.owner == version);
    let reset = failures(&db, version);
    assert_eq!(reset.failures, 0);
    assert!(reset.blocked_until.is_none());
    db.change(version, AccountChange::Disable, deadline())
        .await?;
    assert!(matches!(
        attempt(name(), input("fixture")).await,
        Err(AuthError::Denied)
    ));
    assert!(db.validate(&digest(1), deadline()).await.is_err());
    assert_eq!(service.0.load(Ordering::Relaxed), 9);
    assert_eq!(db.state.lock().expect("測試狀態").accounts.len(), 1);
    Ok(())
}

#[tokio::test]
async fn replacement_invalidates_sessions_and_stale_login_snapshots() -> Result<(), AuthError> {
    let (db, version) = setup().await?;
    issue(&db, version, 1).await?;
    let changed = PasswordRecord::try_from(SecretString::from("changed"))?;
    db.change(version, AccountChange::Password(changed), deadline())
        .await?;
    assert!(db.validate(&digest(1), deadline()).await.is_err());
    assert!(matches!(
        issue(&db, version, 2).await,
        Err(AuthError::Denied)
    ));
    let current = db
        .credentials(&name(), deadline())
        .await?
        .expect("帳號存在");
    assert_eq!(current.version.revision.get(), 2);
    assert!(current.record.expose_secret() == "changed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rotation_has_one_winner_and_logout_is_idempotent() -> Result<(), AuthError> {
    let (db, version) = setup().await?;
    let initial = issue(&db, version, 1).await?;
    let db = Arc::new(db);
    let mut jobs = tokio::task::JoinSet::new();
    for id in 2..=9 {
        let db = Arc::clone(&db);
        jobs.spawn(async move { (id, db.rotate(&digest(1), digest(id), deadline()).await) });
    }
    let mut winners = Vec::new();
    while let Some(done) = jobs.join_next().await {
        let (id, result) = done.expect("輪替完成");
        match result {
            Ok(s) => {
                assert!(s.id == initial.id && s.created == initial.created);
                assert_eq!(s.generation.get(), 2);
                winners.push(id);
            }
            Err(error) => assert_eq!(error, AuthError::Denied),
        }
    }
    assert_eq!(winners.len(), 1);
    let current = digest(*winners.first().expect("唯一成功者"));
    db.revoke(&current, deadline()).await?;
    db.revoke(&current, deadline()).await?;
    assert!(db.validate(&current, deadline()).await.is_err());
    Ok(())
}

#[tokio::test]
async fn oldest_session_expires_first_and_logout_all_is_scoped() -> Result<(), AuthError> {
    let (db, version) = setup().await?;
    let other = db.create("other".parse()?, record(), deadline()).await?;
    issue(
        &db,
        AccountVersion {
            account: other,
            ..version
        },
        9,
    )
    .await?;
    for i in 1..=6 {
        issue(&db, version, i).await?;
    }
    assert!(db.validate(&digest(1), deadline()).await.is_err());
    db.revoke_all(&digest(2), deadline()).await?;
    for i in 2..=6 {
        assert!(db.validate(&digest(i), deadline()).await.is_err());
    }
    assert!(db.validate(&digest(9), deadline()).await.is_ok());
    Ok(())
}

#[tokio::test]
async fn expired_deadline_cannot_publish_a_session() -> Result<(), AuthError> {
    let (db, version) = setup().await?;
    let result = db
        .finish(version, LoginDecision::Issue(digest(1)), Instant::now())
        .await;
    assert!(matches!(result, Err(AuthError::ResultUnknown)));
    assert!(db.state.lock().expect("狀態").sessions.is_empty());
    Ok(())
}

struct LateVerifier;

impl PasswordService for LateVerifier {
    async fn hash(&self, _: Password, _: Instant) -> Result<PasswordRecord, AuthError> {
        Err(AuthError::Unavailable)
    }

    async fn verify(
        &self,
        _: Password,
        _: Option<PasswordRecord>,
        deadline: Instant,
    ) -> Result<bool, AuthError> {
        tokio::time::sleep_until(deadline.into()).await;
        Ok(true)
    }
}

#[tokio::test]
async fn late_success_from_verifier_cannot_create_a_session() -> Result<(), AuthError> {
    let (db, _) = setup().await?;
    let end = Instant::now() + Duration::from_millis(20);
    let result = login(
        &db,
        &LateVerifier,
        &name(),
        input("fixture"),
        digest(1),
        end,
    )
    .await;
    assert!(matches!(result, Err(AuthError::ResultUnknown)));
    assert!(db.state.lock().expect("測試狀態").sessions.is_empty());
    Ok(())
}

proptest! {
    #[test]
    fn session_expiry_checks_idle_and_absolute_deadlines(age in 0u64..50000, idle in 0u64..2500) {
        let owner=AccountVersion {account:AccountId(NonZeroU64::MIN),revision:NonZeroU64::MIN};
        let now=SystemTime::UNIX_EPOCH + Duration::from_secs(50000);
        let session=Session{id:SessionId(NonZeroU64::MIN),owner,generation:NonZeroU64::MIN,
            created:now-Duration::from_secs(age), last_used:now-Duration::from_secs(idle)};
        prop_assert_eq!(session.active(owner,now),idle<=age && idle<1800 && age<43200);
    }
}

#[cfg(feature = "password")]
#[tokio::test]
async fn real_password_service_authenticates_only_the_enrolled_secret() -> Result<(), AuthError> {
    let db = Memory::default();
    time(&db, 0);
    let service = crate::Argon2id::new(1, vec![[42; 32]])?;
    let text = " 測試字元 ".repeat(4);
    let stored = service.hash(input(&text), deadline()).await?;
    let account = db.create(name(), stored, deadline()).await?;
    let result = login(
        &db,
        &service,
        &name(),
        input(text.trim()),
        digest(1),
        deadline(),
    )
    .await;
    assert!(matches!(result, Err(AuthError::Denied)));
    assert!(db.validate(&digest(1), deadline()).await.is_err());
    let signed = login(&db, &service, &name(), input(&text), digest(2), deadline()).await?;
    assert!(signed.owner.account == account);
    assert!(db.validate(&digest(2), deadline()).await? == signed);
    Ok(())
}

#[tokio::test]
async fn rotation_never_resets_absolute_expiry_or_revives_expired_sessions() -> Result<(), AuthError>
{
    let (db, version) = setup().await?;
    issue(&db, version, 1).await?;
    time(&db, 1800);
    assert!(matches!(
        db.rotate(&digest(1), digest(2), deadline()).await,
        Err(AuthError::Denied)
    ));
    issue(&db, version, 3).await?;
    for i in 1..48 {
        time(&db, 1800 + i * 900);
        db.validate(&digest(3), deadline()).await?;
    }
    db.rotate(&digest(3), digest(4), deadline()).await?;
    time(&db, 1800 + 43200);
    assert!(matches!(
        db.validate(&digest(4), deadline()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}
