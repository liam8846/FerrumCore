use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use crate::session::{RETIRED_LIMIT, REVOCATION_WINDOW};
use crate::{
    AccountChange, AccountId, AccountStore, AccountVersion, AuthError, Credentials, FailureWindow,
    LoginDecision, LoginName, PasswordRecord, Session, SessionDigest, SessionId, SessionStore,
    login::check,
};

mod tests;

#[derive(Default)]
struct Memory {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    accounts: HashMap<AccountId, Account>,
    sessions: HashMap<SessionDigest, Session>,
    retired: HashMap<SessionDigest, (SessionId, SystemTime)>,
    next: u64,
    now: Option<SystemTime>,
}

struct Account {
    name: LoginName,
    credentials: Credentials,
    disabled: bool,
    failures: FailureWindow,
}

impl Memory {
    fn transaction<T>(
        &self,
        deadline: Instant,
        work: impl FnOnce(&mut State, SystemTime) -> Result<T, AuthError>,
    ) -> Result<T, AuthError> {
        let mut state = self.state.lock().map_err(|_| AuthError::Unavailable)?;
        check(deadline)?;
        let now = state.now.unwrap_or_else(SystemTime::now);
        state.retired.retain(|_, (_, expires)| *expires > now);
        work(&mut state, now)
    }
}

impl State {
    fn id(&mut self) -> Result<NonZeroU64, AuthError> {
        let next = self
            .next
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(AuthError::Unavailable)?;
        self.next = next.get();
        Ok(next)
    }

    fn account(&mut self, version: AccountVersion) -> Result<&mut Account, AuthError> {
        self.accounts
            .get_mut(&version.account)
            .filter(|a| !a.disabled && a.credentials.version == version)
            .ok_or(AuthError::Denied)
    }

    fn current(&mut self, digest: &SessionDigest, now: SystemTime) -> Result<Session, AuthError> {
        let session = *self.sessions.get(digest).ok_or(AuthError::Denied)?;
        let account = self.account(session.owner)?;
        if !session.active(account.credentials.version, now) {
            return Err(AuthError::Denied);
        }
        Ok(session)
    }

    fn issue(
        &mut self,
        owner: AccountVersion,
        digest: SessionDigest,
        now: SystemTime,
    ) -> Result<Session, AuthError> {
        if self.sessions.contains_key(&digest) || self.retired.contains_key(&digest) {
            return Err(AuthError::Conflict);
        }
        let session = Session {
            id: SessionId(self.id()?),
            owner,
            generation: NonZeroU64::MIN,
            created: now,
            last_used: now,
        };
        self.sessions
            .retain(|_, s| s.owner.account != owner.account || s.active(owner, now));
        let active = self.sessions.values().filter(|s| s.owner == owner);
        if active.clone().count() >= Session::MAX_ACTIVE {
            let oldest = active
                .min_by_key(|s| (s.created, s.id.0))
                .ok_or(AuthError::Unavailable)?
                .id;
            self.sessions.retain(|_, s| s.id != oldest);
        }
        self.sessions.insert(digest, session);
        Ok(session)
    }
}

impl AccountStore for Memory {
    async fn create(
        &self,
        name: LoginName,
        record: PasswordRecord,
        deadline: Instant,
    ) -> Result<AccountId, AuthError> {
        self.transaction(deadline, |state, _| {
            if state.accounts.values().any(|a| a.name == name) {
                return Err(AuthError::Conflict);
            }
            let id = AccountId(state.id()?);
            let version = AccountVersion {
                account: id,
                revision: NonZeroU64::MIN,
            };
            state.accounts.insert(
                id,
                Account {
                    name,
                    credentials: Credentials { version, record },
                    disabled: false,
                    failures: FailureWindow::default(),
                },
            );
            Ok(id)
        })
    }

    async fn change(
        &self,
        expected: AccountVersion,
        change: AccountChange,
        deadline: Instant,
    ) -> Result<(), AuthError> {
        self.transaction(deadline, |state, _| {
            let account = state.account(expected)?;
            account.credentials.version.revision = expected
                .revision
                .checked_add(1)
                .ok_or(AuthError::Unavailable)?;
            match change {
                AccountChange::Disable => account.disabled = true,
                AccountChange::Password(record) => account.credentials.record = record,
            }
            account.failures = FailureWindow::default();
            state
                .sessions
                .retain(|_, s| s.owner.account != expected.account);
            Ok(())
        })
    }

    async fn credentials(
        &self,
        name: &LoginName,
        deadline: Instant,
    ) -> Result<Option<Credentials>, AuthError> {
        self.transaction(deadline, |state, now| {
            Ok(state
                .accounts
                .values()
                .find(|a| a.name == *name && !a.disabled && !a.failures.blocked(now))
                .map(|a| a.credentials.clone()))
        })
    }

    async fn finish(
        &self,
        expected: AccountVersion,
        decision: LoginDecision,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        self.transaction(deadline, |state, now| {
            let account = state.account(expected)?;
            if account.failures.blocked(now) {
                return Err(AuthError::Denied);
            }
            let LoginDecision::Issue(digest) = decision else {
                account.failures.failed(now)?;
                return Err(AuthError::Denied);
            };
            let session = state.issue(expected, digest, now)?;
            state.account(expected)?.failures = FailureWindow::default();
            Ok(session)
        })
    }
}

impl SessionStore for Memory {
    async fn validate(
        &self,
        digest: &SessionDigest,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        self.transaction(deadline, |state, now| {
            let mut session = state.current(digest, now)?;
            if session.activity_due(now) {
                session.last_used = now;
                state.sessions.insert(digest.clone(), session);
            }
            Ok(session)
        })
    }

    async fn rotate(
        &self,
        old: &SessionDigest,
        new: SessionDigest,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        self.transaction(deadline, |state, now| {
            let mut session = state.current(old, now)?;
            session.cookie_age(now)?;
            session.last_used = now;
            if state.sessions.contains_key(&new) || state.retired.contains_key(&new) {
                return Err(AuthError::Conflict);
            }
            session.generation = session
                .generation
                .checked_add(1)
                .ok_or(AuthError::Unavailable)?;
            if state
                .retired
                .values()
                .filter(|(id, _)| *id == session.id)
                .count()
                >= usize::from(RETIRED_LIMIT)
            {
                return Err(AuthError::Busy);
            }
            let expires = now
                .checked_add(REVOCATION_WINDOW)
                .ok_or(AuthError::Unavailable)?;
            state.retired.insert(old.clone(), (session.id, expires));
            state.sessions.remove(old);
            state.sessions.insert(new, session);
            Ok(session)
        })
    }

    async fn revoke(&self, digest: &SessionDigest, deadline: Instant) -> Result<(), AuthError> {
        self.transaction(deadline, |state, _| {
            if let Some(&(id, _)) = state.retired.get(digest) {
                state.sessions.retain(|_, session| session.id != id);
            } else {
                state.sessions.remove(digest);
            }
            Ok(())
        })
    }

    async fn revoke_all(
        &self,
        current: &SessionDigest,
        deadline: Instant,
    ) -> Result<(), AuthError> {
        self.transaction(deadline, |state, now| {
            let owner = state.current(current, now)?.owner;
            state
                .sessions
                .retain(|_, s| s.owner.account != owner.account);
            Ok(())
        })
    }
}
