use super::RedisError;
use redis::{Client, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, TlsCertificates};
use secrecy::{ExposeSecret, SecretString};
use std::path::Path;
use std::time::Instant;

const INVALID: RedisError = RedisError::Configuration;

fn value(key: &str) -> Result<String, RedisError> {
    let text = std::env::var(key).map_err(|_| INVALID)?;
    if text.is_empty() || text.len() > 4096 || text.chars().any(char::is_control) {
        return Err(INVALID);
    }
    Ok(text)
}

fn valid_user(user: &str) -> bool {
    user != "default"
        && !user.is_empty()
        && user.len() <= 48
        && user
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn password(text: &SecretString) -> Result<&str, RedisError> {
    let raw = text.expose_secret();
    let line = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    if !(16..=512).contains(&line.len()) || !line.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(INVALID);
    }
    Ok(line)
}

pub(super) struct Settings {
    host: String,
    port: std::num::NonZeroU16,
    pub(super) user: String,
    pub(super) generation: Option<Generation>,
    secret: SecretString,
    ca: Vec<u8>,
}

pub(super) struct Generation(String);

impl Generation {
    fn parse(user: &str, process: &str, epoch: &str, secret: &str) -> Result<Self, RedisError> {
        let valid = |s: &str, length: usize| {
            s.len() == length
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        if !valid(process, 40)
            || !valid(epoch, 32)
            || user.strip_prefix("fc_") != Some(process)
            || [process, epoch, user].contains(&secret)
            || !valid(secret, 64)
            || secret.contains(process)
            || secret.contains(epoch)
        {
            return Err(INVALID);
        }
        Ok(Self(format!("{process}:{epoch}")))
    }

    fn load(user: &str, secret: &str) -> Result<Option<Self>, RedisError> {
        let process = "FERRUM_REDIS_RUN_ID";
        let epoch = "FERRUM_REDIS_EPOCH";
        if !user.starts_with("fc_")
            && std::env::var_os(process).is_none()
            && std::env::var_os(epoch).is_none()
        {
            return Ok(None);
        }
        Self::parse(user, &value(process)?, &value(epoch)?, secret).map(Some)
    }

    pub(super) fn marker(&self) -> &str {
        &self.0
    }
}

pub(super) fn load(end: Instant) -> Result<Settings, RedisError> {
    let host = value("FERRUM_REDIS_HOST")?;
    let port = value("FERRUM_REDIS_PORT")?
        .parse::<std::num::NonZeroU16>()
        .map_err(|_| INVALID)?;
    let user = value("FERRUM_REDIS_USER")?;
    if !valid_user(&user)
        || host.len() > 253
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(INVALID);
    }
    let bytes =
        ferrum_runtime::read_controlled(Path::new(&value("FERRUM_REDIS_PASSWORD_FILE")?), 514, end)
            .map_err(|_| INVALID)?;
    let secret =
        SecretString::from(std::str::from_utf8(bytes.expose_secret()).map_err(|_| INVALID)?);
    let generation = Generation::load(&user, password(&secret)?)?;
    let ca =
        ferrum_runtime::read_controlled(Path::new(&value("FERRUM_REDIS_CA_FILE")?), 65536, end)
            .map_err(|_| INVALID)?;
    if !ca
        .expose_secret()
        .starts_with(b"-----BEGIN CERTIFICATE-----")
    {
        return Err(INVALID);
    }
    Ok(Settings {
        host,
        port,
        user,
        generation,
        secret,
        ca: ca.expose_secret().to_vec(),
    })
}

impl Settings {
    pub(super) fn client(&self) -> Result<Client, RedisError> {
        let credentials = RedisConnectionInfo::default()
            .set_username(&self.user)
            .set_password(password(&self.secret)?)
            .set_skip_set_lib_name();
        let info = ConnectionAddr::TcpTls {
            host: self.host.clone(),
            port: self.port.get(),
            insecure: false,
            tls_params: None,
        }
        .into_connection_info()
        .map_err(|_| INVALID)?
        .set_redis_settings(credentials);
        let certificates = TlsCertificates {
            client_tls: None,
            root_cert: Some(self.ca.clone()),
        };
        Client::build_with_tls(info, certificates).map_err(|_| INVALID)
    }
}

#[cfg(test)]
mod tests;
