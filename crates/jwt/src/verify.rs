use super::JwtError;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::VerifyingKey;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Instant, SystemTime};

#[cfg(test)]
mod tests;

const INVALID: JwtError = JwtError::Configuration;
const DENY: JwtError = JwtError::Rejected;

struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Fields<V>(std::marker::PhantomData<V>);
        impl<'de, V: Deserialize<'de>> serde::de::Visitor<'de> for Fields<V> {
            type Value = Object<V>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("具名欄位的 JSON 物件")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Self::Value, M::Error> {
                V::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        input.deserialize_map(Fields(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    issuer: String,
    audience: String,
    keys: Vec<Object<PublicKey>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicKey {
    kid: String,
    x: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Protected {
    alg: String,
    typ: String,
    kid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    iss: String,
    aud: String,
    sub: String,
    jti: String,
    iat: u64,
    nbf: u64,
    exp: u64,
    scope: String,
}

/// 不可變的本機政策。只接受固定的 Ed25519 驗章和單一簽發者、受眾。
pub struct Verifier {
    validation: Validation,
    keys: BTreeMap<String, DecodingKey>,
}

/// 通過簽章及宣告檢查的資料，尚未通過線上撤銷與權限檢查。不可直接視為主體。
pub struct Verified {
    issuer: String,
    audience: String,
    subject: String,
    token_id: String,
    scopes: BTreeSet<String>,
    expires: u64,
}

impl Verified {
    /// 取得通過驗證的簽發者，供撤銷來源隔離。
    pub fn issuer(&self) -> &str {
        &self.issuer
    }
    /// 取得通過驗證的單一受眾。
    pub fn audience(&self) -> &str {
        &self.audience
    }
    /// 取得簽發者命名空間內的主體，不可直接對映本機帳號。
    pub fn subject(&self) -> &str {
        &self.subject
    }
    /// 取得只供即時撤銷查詢的識別碼，禁止記錄。
    pub fn token_id(&self) -> &str {
        &self.token_id
    }
    /// 取得權限上界。仍須逐項檢查現行授權。
    pub fn scopes(&self) -> &BTreeSet<String> {
        &self.scopes
    }
    /// 取得到期的 Unix 秒數，等於此時刻即失效。
    pub fn expires(&self) -> u64 {
        self.expires
    }
}

fn identifier(value: &str, maximum: usize) -> bool {
    (1..=maximum).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn valid_scope(value: &str) -> bool {
    let mut bytes = value.bytes();
    (1..=64).contains(&value.len())
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b':' | b'-' | b'_')
        })
}

fn validate(claims: Claims, now: u64) -> Result<Verified, JwtError> {
    if claims.iss.is_empty()
        || claims.aud.is_empty()
        || claims.iat > claims.nbf
        || claims.nbf > now
        || claims.exp <= now
        || claims.exp.saturating_sub(claims.iat) > 300
        || !identifier(&claims.sub, 120)
        || !identifier(&claims.jti, 128)
        || claims.jti.len() < 16
    {
        return Err(DENY);
    }
    let mut scopes = BTreeSet::new();
    for scope in claims.scope.split(' ') {
        if !valid_scope(scope) || scopes.len() >= 64 || !scopes.insert(scope.to_owned()) {
            return Err(DENY);
        }
    }
    Ok(Verified {
        issuer: claims.iss,
        audience: claims.aud,
        subject: claims.sub,
        token_id: claims.jti,
        scopes,
        expires: claims.exp,
    })
}

fn key(raw: &str) -> Result<DecodingKey, JwtError> {
    let candidate = DecodingKey::from_ed_components(raw).map_err(|_| INVALID)?;
    let bytes: &[u8; 32] = candidate
        .try_get_as_bytes()
        .map_err(|_| INVALID)?
        .try_into()
        .map_err(|_| INVALID)?;
    let parsed = VerifyingKey::from_bytes(bytes).map_err(|_| INVALID)?;
    if parsed.is_weak() {
        return Err(INVALID);
    }
    Ok(candidate)
}

impl Verifier {
    /// 確認撤銷權威的簽發者與受眾均精確符合本世代。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_jwt::JwtError> {
    /// # let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/public.json");
    /// # let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    /// let verifier = ferrum_jwt::Verifier::load_blocking(&path, end)?;
    /// assert!(verifier.matches_authority("https://fixture.invalid", "api"));
    /// assert!(!verifier.matches_authority("https://fixture.invalid", "other"));
    /// assert!(!verifier.matches_authority("", ""));
    /// # Ok(())
    /// # }
    /// ```
    pub fn matches_authority(&self, issuer: &str, audience: &str) -> bool {
        self.validation
            .iss
            .as_ref()
            .is_some_and(|values| values.contains(issuer))
            && self
                .validation
                .aud
                .as_ref()
                .is_some_and(|values| values.contains(audience))
    }

    /// 在父期限內雙讀單行 JSON，拒絕符號連結、超長、未知欄位、弱金鑰及重複識別碼。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_jwt::JwtError> {
    /// let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/public.json");
    /// let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    /// let verifier = ferrum_jwt::Verifier::load(&path, end).await?;
    /// assert!(verifier.matches_authority("https://fixture.invalid", "api"));
    /// assert!(ferrum_jwt::Verifier::load(&path, std::time::Instant::now()).await.is_err());
    /// # Ok(())
    /// # }
    /// ```
    pub async fn load(path: &Path, end: Instant) -> Result<Self, JwtError> {
        if Instant::now() >= end {
            return Err(INVALID);
        }
        let path = path.to_owned();
        let jobs = ferrum_runtime::Blocking::new(1).map_err(|_| INVALID)?;
        let result = jobs
            .run(end, move || Self::load_blocking(&path, end))
            .await
            .map_err(|_| INVALID)?;
        jobs.drain(end).await.map_err(|_| INVALID)?;
        result
    }

    /// 供有界阻塞池使用的同步載入。檔案不穩、無效或逾期時拒絕。禁止在非同步工作執行緒直接呼叫。
    ///
    /// ```
    /// let path = std::path::Path::new("keys.json");
    /// assert!(ferrum_jwt::Verifier::load_blocking(path, std::time::Instant::now()).is_err());
    /// ```
    pub fn load_blocking(path: &Path, end: Instant) -> Result<Self, JwtError> {
        if Instant::now() >= end {
            return Err(INVALID);
        }
        let data = ferrum_runtime::read_controlled(path, 8192, end).map_err(|_| INVALID)?;
        let raw = std::str::from_utf8(data.expose_secret()).map_err(|_| INVALID)?;
        let result = Self::parse(raw)?;
        if Instant::now() >= end {
            return Err(INVALID);
        }
        Ok(result)
    }

    fn parse(text: &str) -> Result<Self, JwtError> {
        let raw = text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(text);
        if !raw.starts_with('{')
            || raw.chars().any(char::is_control)
            || jsonwebtoken::crypto::CryptoProvider::try_get_default().is_none()
        {
            return Err(INVALID);
        }
        let policy: Policy = serde_json::from_str(raw).map_err(|_| INVALID)?;
        for value in [&policy.issuer, &policy.audience] {
            if !(1..=256).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(INVALID);
            }
        }
        if !(1..=8).contains(&policy.keys.len()) {
            return Err(INVALID);
        }
        let mut keys = BTreeMap::new();
        let mut unique = BTreeSet::new();
        for Object(item) in policy.keys {
            if !identifier(&item.kid, 48)
                || !unique.insert(item.x.clone())
                || keys.insert(item.kid, key(&item.x)?).is_some()
            {
                return Err(INVALID);
            }
        }
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.leeway = 0;
        validation.validate_nbf = true;
        validation.set_issuer(&[policy.issuer]);
        validation.set_audience(&[policy.audience]);
        validation.set_required_spec_claims(&["exp", "nbf", "iss", "aud", "sub"]);
        Ok(Self { validation, keys })
    }

    /// 驗證受保護標頭、簽章、受眾、時效及權限格式。所有權杖錯誤一律拒絕，不嘗試其他金鑰。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_jwt::JwtError> {
    /// # let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/public.json");
    /// # let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    /// let verifier = ferrum_jwt::Verifier::load_blocking(&path, end)?;
    /// let token = secrecy::SecretString::from("invalid");
    /// assert!(matches!(verifier.verify(&token), Err(ferrum_jwt::JwtError::Rejected)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn verify(&self, token: &SecretString) -> Result<Verified, JwtError> {
        let raw = token.expose_secret();
        if raw.len() > 4089
            || !raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(DENY);
        }
        let mut parts = raw.split('.');
        let (Some(header), Some(payload), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(DENY);
        };
        if header.len() > 512 || payload.is_empty() || signature.len() != 86 {
            return Err(DENY);
        }
        let bytes = URL_SAFE_NO_PAD.decode(header).map_err(|_| DENY)?;
        if !bytes.starts_with(b"{") {
            return Err(DENY);
        }
        let protected: Protected = serde_json::from_slice(&bytes).map_err(|_| DENY)?;
        if protected.alg != "EdDSA" || protected.typ != "at+jwt" {
            return Err(DENY);
        }
        let key = self.keys.get(&protected.kid).ok_or(DENY)?;
        let data = decode::<Object<Claims>>(raw, key, &self.validation).map_err(|_| DENY)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| DENY)?
            .as_secs();
        validate(data.claims.0, now)
    }
}
