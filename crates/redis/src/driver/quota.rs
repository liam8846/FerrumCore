use super::{Redis, RedisError};
use ferrum_kernel::SourceIdentity;
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use std::time::Instant;

#[cfg(test)]
mod tests;

/// 固定的跨實例來源額度。一般請求與登入使用不同的有界集合。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Quota {
    /// 每來源每秒十六筆，突發三十二筆。
    Source,
    /// 每登入來源每秒一筆，突發五筆。
    Login,
}

impl Quota {
    fn policy(self) -> (&'static str, u32, u32) {
        match self {
            Self::Source => ("ferrum:quota:v3:source", 16, 32),
            Self::Login => ("ferrum:quota:v3:login", 1, 5),
        }
    }
}

fn field(source: SourceIdentity) -> [u8; 32] {
    match source.address() {
        IpAddr::V4(v4) => Sha256::digest(v4.octets()).into(),
        IpAddr::V6(v6) => Sha256::digest(v6.octets()).into(),
    }
}

const AUTHORITY: &str = "ferrum:quota:v3:authority";

const OPERATION: &str = r#"
local authority, a, b = KEYS[1], KEYS[2], KEYS[3]
local expected = ARGV[1]
local can = redis.acl_check_cmd
local function writable(key)
    return can('HSETEX', key, 'PXAT', '9999999999999', 'FIELDS', 1, 'check', '0')
end
local function usable(key)
    return writable(key) and can('HPEXPIRETIME', key, 'FIELDS', 1, 'check') and
           not can('HDEL', key, 'check') and not can('HRANDFIELD', key, 1)
end
if can('INFO', 'server') or can('CONFIG', 'GET', 'maxmemory') or
   can('ACL','SETUSER','test') or can('ACL','LIST') or
   writable(authority) or not usable(a) or not usable(b) then
    return -3
end
local function read(key, field)
    return redis.call('HGET', key, field)
end
local function expires(key, field)
    return redis.call('HPEXPIRETIME', key, 'FIELDS', 1, field)[1]
end
if read(authority, 'generation') ~= expected or
   read(a, 'seed') ~= expected or read(b, 'seed') ~= expected then
    return -2
end
local clock = redis.call('TIME')
local now = tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
local count = redis.call('HLEN', a)
local other = redis.call('HLEN', b)
if count < 1 or count > 16385 or other < 1 or other > 16385 then
    return -2
end
if count ~= other then
    return -4
end
if #ARGV == 1 then
    if count >= 16385 then return -1 end
    return 1
end
local field, rate, maximum = ARGV[2], tonumber(ARGV[3]), tonumber(ARGV[4]) * 1000
local prior = read(a, field)
local prior_expiry = expires(a, field)
if prior ~= read(b, field) or prior_expiry ~= expires(b, field) then
    return -2
end
local credit = maximum
local function state(value, expiry)
    local stamp, balance = string.match(value, '^(%d+):(%d+)$')
    stamp, balance = tonumber(stamp), tonumber(balance)
    if not stamp or not balance or stamp > now or now - stamp >= 60000 or
       balance > maximum - 1000 or expiry ~= stamp + 60000 or
       string.format('%.0f:%.0f', stamp, balance) ~= value then
        return nil
    end
    return stamp, balance
end
if prior then
    local stamp, balance = state(prior, prior_expiry)
    if not stamp then return -2 end
    credit = math.min(maximum, balance + (now - stamp) * rate)
elseif prior_expiry ~= -2 then
    return -2
elseif count >= 16385 then
    return -1
end
if credit < 1000 then
    return 0
end
local stored = string.format('%.0f:%.0f', now, credit - 1000)
local deadline = string.format('%.0f', now + 60000)
local function debit(key)
    return redis.call('HSETEX', key, 'PXAT', deadline, 'FIELDS', 1, field, stored)
end
if debit(a) ~= 1 or debit(b) ~= 1 or read(a, field) ~= stored or read(b, field) ~= stored or
   expires(a, field) ~= tonumber(deadline) or expires(b, field) ~= tonumber(deadline) then
    return -2
end
return 1
"#;

fn outcome(code: i64) -> Result<bool, RedisError> {
    match code {
        1 => Ok(true),
        0 => Ok(false),
        -1 => Err(RedisError::Capacity),
        -4 => Err(RedisError::CountMismatch),
        -3 => Err(RedisError::Unavailable),
        _ => Err(RedisError::Unknown),
    }
}

impl Redis {
    fn operation(&self, quota: Quota) -> Result<redis::Cmd, RedisError> {
        let generation = self
            .settings
            .generation
            .as_ref()
            .ok_or(RedisError::Configuration)?;
        let mut command = redis::cmd("EVAL");
        let base = quota.policy().0;
        command
            .arg(OPERATION)
            .arg(3)
            .arg(AUTHORITY)
            .arg(format!("{base}:a"))
            .arg(format!("{base}:b"))
            .arg(generation.marker());
        Ok(command)
    }

    /// 不寫入資料，確認配額所需的指令、命名空間、ACL 與身分容量。未檢查剩餘記憶體。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_redis::RedisError> {
    /// use ferrum_redis::{Redis, RedisError};
    /// use std::time::{Duration, Instant};
    /// # assert!(matches!(Redis::connect(Instant::now()).await, Err(RedisError::Unavailable)));
    /// # let Some(root) = std::env::var_os("FERRUM_REDIS_ISOLATED_DOCS") else { return Ok(()) };
    /// # let root = std::path::PathBuf::from(root);
    /// # assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    /// # assert!(root.file_name().and_then(|v| v.to_str()).is_some_and(|v| v.starts_with("ferrum-redis-doc-")));
    /// # assert_eq!(std::env::var("FERRUM_REDIS_HOST").as_deref(), Ok("127.0.0.1"));
    /// # assert_eq!(std::env::var_os("FERRUM_REDIS_PASSWORD_FILE"), Some(root.join("service.pass").into_os_string()));
    /// let end = Instant::now() + Duration::from_secs(2);
    /// let client = Redis::connect(end).await?;
    /// use ferrum_redis::Quota;
    /// assert_eq!(client.check_quota(Quota::Login, Instant::now()).await, Err(RedisError::Unavailable));
    /// client.check_quota(Quota::Login, end).await?;
    /// # client.close(end).await?;
    /// # assert_eq!(client.connections(), 1);
    /// # assert_eq!(client.failures(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn check_quota(&self, quota: Quota, end: Instant) -> Result<(), RedisError> {
        let command = self.operation(quota)?;
        self.command(&command, end, |code: i64| {
            if outcome(code)? {
                Ok(())
            } else {
                Err(RedisError::Unavailable)
            }
        })
        .await
    }

    /// 以伺服器時間原子扣取一筆。僅有明確超額回傳 false，逾時或未明均不得放行或重播。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_redis::RedisError> {
    /// use ferrum_redis::{Redis, RedisError};
    /// use std::time::{Duration, Instant};
    /// # assert!(matches!(Redis::connect(Instant::now()).await, Err(RedisError::Unavailable)));
    /// # let Some(root) = std::env::var_os("FERRUM_REDIS_ISOLATED_DOCS") else { return Ok(()) };
    /// # let root = std::path::PathBuf::from(root);
    /// # assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    /// # assert!(root.file_name().and_then(|v| v.to_str()).is_some_and(|v| v.starts_with("ferrum-redis-doc-")));
    /// # assert_eq!(std::env::var("FERRUM_REDIS_HOST").as_deref(), Ok("127.0.0.1"));
    /// # assert_eq!(std::env::var_os("FERRUM_REDIS_PASSWORD_FILE"), Some(root.join("service.pass").into_os_string()));
    /// let end = Instant::now() + Duration::from_secs(2);
    /// let client = Redis::connect(end).await?;
    /// use ferrum_redis::Quota;
    /// let ip = std::net::Ipv4Addr::new(203, 0, 113, 49).into();
    /// assert_eq!(client.admit(Quota::Login, ip, Instant::now()).await, Err(RedisError::Unavailable));
    /// assert!(client.admit(Quota::Login, ip, end).await?);
    /// # client.close(end).await?;
    /// # assert_eq!(client.connections(), 1);
    /// # assert_eq!(client.failures(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn admit(
        &self,
        quota: Quota,
        source: IpAddr,
        end: Instant,
    ) -> Result<bool, RedisError> {
        let (_, rate, burst) = quota.policy();
        let mut command = self.operation(quota)?;
        command
            .arg(field(SourceIdentity::new(source)).as_slice())
            .arg(rate)
            .arg(burst);
        self.command(&command, end, outcome).await
    }
}
