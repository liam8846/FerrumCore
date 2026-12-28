use crate::{
    ApiError, AuthHeaders, Authenticator, ClientInfo, Principal, ServerError, Settings,
    admission::route::Admission, routes::Authenticators,
};
use axum::http::{HeaderMap, StatusCode, header};
use ferrum_jwt::{Verified, Verifier};
use ferrum_runtime::Blocking;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    future::Future,
    num::NonZeroU64,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    generation: NonZeroU64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grants {
    issuer: String,
    audience: String,
    entries: Vec<Entry>,
}

struct Entry {
    sub: String,
    jti: String,
    expires: u64,
    scopes: BTreeSet<String>,
}

fn identifier(value: &str, length: std::ops::RangeInclusive<usize>) -> bool {
    length.contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

struct EntryFields;

impl<'de> serde::de::Visitor<'de> for EntryFields {
    type Value = Entry;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("具名欄位的授權項目")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Entry, M::Error> {
        use serde::de::Error;

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            sub: String,
            jti: String,
            expires: u64,
            scopes: Vec<String>,
        }

        let Fields {
            sub,
            jti,
            expires,
            scopes: items,
        } = Fields::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
        if !identifier(&sub, 1..=120)
            || !identifier(&jti, 16..=128)
            || expires == 0
            || items.len() > 64
        {
            return Err(M::Error::custom("授權項目超出限制或識別碼無效"));
        }
        let mut scopes = BTreeSet::new();
        for item in items {
            if !crate::auth::valid_scope(&item) || !scopes.insert(item) {
                return Err(M::Error::custom("授權範圍無效或重複"));
            }
        }
        Ok(Entry {
            sub,
            jti,
            expires,
            scopes,
        })
    }
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_map(EntryFields)
    }
}

pub(crate) struct Access {
    generation: NonZeroU64,
    verifier: Verifier,
    directory: PathBuf,
    pub(crate) jobs: Arc<Blocking>,
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        ferrum_error::error_code!("jwt.unavailable"),
    )
}

fn grants(directory: &Path, end: Instant) -> Result<Grants, ApiError> {
    let data = ferrum_runtime::read_controlled(&directory.join("active.json"), 65_536, end)
        .map_err(|_| unavailable())?;
    let first = std::str::from_utf8(data.expose_secret()).map_err(|_| unavailable())?;
    let line = first
        .strip_suffix("\r\n")
        .or_else(|| first.strip_suffix('\n'))
        .unwrap_or(first);
    if !line.starts_with('{') || line.chars().any(char::is_control) {
        return Err(unavailable());
    }
    let result = parse_grants(line)?;
    if Instant::now() >= end {
        return Err(unavailable());
    }
    Ok(result)
}

fn parse_grants(line: &str) -> Result<Grants, ApiError> {
    let grants: Grants = serde_json::from_str(line).map_err(|_| unavailable())?;
    let valid = |value: &str| {
        (1..=256).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
    };
    if grants.entries.len() > 256 || !valid(&grants.issuer) || !valid(&grants.audience) {
        return Err(unavailable());
    }
    let mut seen = BTreeSet::new();
    for entry in &grants.entries {
        if !seen.insert(&entry.jti) {
            return Err(unavailable());
        }
    }
    Ok(grants)
}

fn authorize(grants: Grants, token: Verified) -> Result<Principal, ApiError> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| unavailable())?
        .as_secs();
    if grants.issuer != token.issuer()
        || grants.audience != token.audience()
        || now >= token.expires()
    {
        return Err(ApiError::unauthorized());
    }
    let entry = grants
        .entries
        .into_iter()
        .find(|entry| {
            entry.jti == token.token_id()
                && entry.sub == token.subject()
                && now < entry.expires
                && token.expires() <= entry.expires
        })
        .ok_or_else(ApiError::unauthorized)?;
    if !token.scopes().is_subset(&entry.scopes) {
        return Err(ApiError::forbidden());
    }
    Principal::new(
        format!("jwt.{}", token.subject()),
        token.scopes().iter().cloned(),
    )
}

type Endpoints = std::collections::BTreeMap<ferrum_kernel::ModuleId, Vec<crate::Endpoint>>;

pub(super) fn registered(endpoints: &Endpoints) -> bool {
    endpoints
        .values()
        .flatten()
        .any(crate::Endpoint::accepts_jwt)
}

pub(super) fn requires_restart(endpoints: &Endpoints, old: &Settings, next: &Settings) -> bool {
    registered(endpoints)
        && endpoints.iter().any(|(id, routes)| {
            (id.as_str() == "jwt"
                || (id.as_str() == "identity" && routes.iter().any(crate::Endpoint::accepts_jwt)))
                && old.enabled().any(|item| item == id) != next.enabled().any(|item| item == id)
        })
}

pub(super) async fn prepare(
    mut auth: Authenticators,
    settings: &Settings,
    end: Instant,
) -> Result<Authenticators, ServerError> {
    let Some(id) = settings.enabled().find(|id| id.as_str() == "jwt") else {
        return Ok(auth);
    };
    if !ferrum_config::IpNet::restricted_proxies(settings.trusted_proxies()) {
        return Err(ServerError::Argument);
    }
    let options = settings
        .module_config::<Options>(id)?
        .ok_or(ServerError::Argument)?;
    if let Some(previous) = &auth.jwt {
        if previous.generation > options.generation {
            return Err(ServerError::Argument);
        }
        if previous.generation == options.generation {
            return Ok(auth);
        }
    }
    let directory = std::env::var_os("FERRUM_JWT_DIRECTORY")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(ServerError::Dependency)?;
    let jobs = match &auth.jwt {
        Some(old) => old.jobs.clone(),
        None => Arc::new(Blocking::new(16)?),
    };
    let path = directory.clone();
    let (authority, verifier) = jobs
        .run(end, move || {
            let authority = grants(&path, end).map_err(|_| ServerError::Dependency)?;
            let file = path.join(format!("keys-{}.json", options.generation));
            let verifier =
                Verifier::load_blocking(&file, end).map_err(|_| ServerError::Dependency)?;
            Ok::<_, ServerError>((authority, verifier))
        })
        .await??;
    if !verifier.matches_authority(&authority.issuer, &authority.audience) {
        return Err(ServerError::Dependency);
    }
    auth.jwt = Some(Arc::new(Access {
        generation: options.generation,
        verifier,
        directory,
        jobs,
    }));
    Ok(auth)
}

struct RequestVerifier {
    access: Arc<Access>,
    end: Instant,
}

impl Authenticator for RequestVerifier {
    fn authenticate<'a>(
        &'a self,
        headers: &'a AuthHeaders,
        client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            if !client.is_https() {
                return Err(ApiError::forbidden());
            }
            let token = SecretString::from(
                headers
                    .bearer_token()
                    .ok_or_else(ApiError::unauthorized)?
                    .to_owned(),
            );
            let access = self.access.clone();
            let end = self.end;
            if Instant::now() >= end {
                return Err(unavailable());
            }
            let principal = self
                .access
                .jobs
                .run(end, move || {
                    if Instant::now() >= end {
                        return Err(unavailable());
                    }
                    let verified = access
                        .verifier
                        .verify(&token)
                        .map_err(|_| ApiError::unauthorized())?;
                    authorize(grants(&access.directory, end)?, verified)
                })
                .await
                .map_err(|_| unavailable())??;
            if Instant::now() >= end {
                return Err(unavailable());
            }
            Ok(principal)
        })
    }
}

pub(crate) async fn authenticate(
    auth: &Authenticators,
    headers: &HeaderMap,
    admission: &Admission,
) -> Result<Principal, ApiError> {
    if headers.contains_key(header::COOKIE)
        || headers.get_all(header::AUTHORIZATION).iter().count() != 1
    {
        return Err(ApiError::unauthorized());
    }
    let access = auth.jwt.clone().ok_or_else(unavailable)?;
    let end = admission
        .deadline
        .into_std()
        .min(Instant::now() + Duration::from_millis(500));
    RequestVerifier { access, end }
        .authenticate(&AuthHeaders::from_header_map(headers), admission.client)
        .await
}
