use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use crate::{ConfigError, Issue};

#[cfg(test)]
mod tests;

/// 已驗證的 IPv4 或 IPv6 CIDR 網段，用於識別可信反向代理來源。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

impl IpNet {
    /// 僅接受非空且未涵蓋整個 IPv4、IPv6 或 IPv4 映射空間的代理清單。
    /// 網段聯集也受檢查，不能以拆分 CIDR 規避。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_config::ConfigError> {
    /// use ferrum_config::IpNet;
    /// assert!(IpNet::restricted_proxies(&["127.0.0.1/32".parse()?]));
    /// assert!(!IpNet::restricted_proxies(&["0.0.0.0/1".parse()?, "128.0.0.0/1".parse()?]));
    /// # Ok(()) }
    /// ```
    pub fn restricted_proxies(nets: &[Self]) -> bool {
        let mut v6 = Vec::new();
        let mut mapped = Vec::new();
        let first = u128::from(Ipv4Addr::UNSPECIFIED.to_ipv6_mapped());
        let last = first | u128::from(u32::MAX);
        for net in nets {
            let prefix = u32::from(net.prefix);
            match net.addr {
                IpAddr::V4(ip) => {
                    let start = u128::from(ip.to_ipv6_mapped());
                    let mask = u32::MAX.checked_shr(prefix).unwrap_or(0);
                    mapped.push((start, start | u128::from(mask)));
                }
                IpAddr::V6(ip) => {
                    let start = u128::from(ip);
                    let end = start | u128::MAX.checked_shr(prefix).unwrap_or(0);
                    v6.push((start, end));
                    if end >= first && start <= last {
                        mapped.push((start.max(first), end.min(last)));
                    }
                }
            }
        }
        !nets.is_empty() && !covers(v6, 0, u128::MAX) && !covers(mapped, first, last)
    }

    /// 判斷指定位址是否落於此網段內。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_config::ConfigError> {
    /// use std::net::{IpAddr, Ipv4Addr};
    /// let net: ferrum_config::IpNet = "127.0.0.1/32".parse()?;
    /// assert!(net.contains(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(target)) => {
                mask_v4(net, self.prefix) == mask_v4(target, self.prefix)
            }
            (IpAddr::V6(net), IpAddr::V6(target)) => {
                mask_v6(net, self.prefix) == mask_v6(target, self.prefix)
            }
            _ => false,
        }
    }
}

fn covers(mut ranges: Vec<(u128, u128)>, mut next: u128, last: u128) -> bool {
    ranges.sort_unstable();
    for (start, end) in ranges {
        if start > next {
            return false;
        }
        if end >= last {
            return true;
        }
        next = next.max(end + 1);
    }
    false
}

impl fmt::Display for IpNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

impl FromStr for IpNet {
    type Err = ConfigError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || ConfigError::new("http.trusted_proxies", Issue::InvalidValue);
        if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(invalid());
        }
        let (addr_text, prefix_text) = value.split_once('/').ok_or_else(invalid)?;
        let addr: IpAddr = addr_text.parse().map_err(|_| invalid())?;
        let prefix = parse_prefix(prefix_text, addr.is_ipv6()).ok_or_else(invalid)?;
        let normalized = match addr {
            IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from(mask_v4(v4, prefix))),
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(mask_v6(v6, prefix))),
        };
        Ok(Self {
            addr: normalized,
            prefix,
        })
    }
}

fn parse_prefix(text: &str, ipv6: bool) -> Option<u8> {
    if text.is_empty()
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return None;
    }
    let prefix: u8 = text.parse().ok()?;
    let max = if ipv6 { 128 } else { 32 };
    (prefix <= max).then_some(prefix)
}

fn mask_v4(ip: Ipv4Addr, prefix: u8) -> u32 {
    let bits = u32::from(ip);
    if prefix == 0 {
        0
    } else {
        bits & (!0u32 << (32 - prefix))
    }
}

fn mask_v6(ip: Ipv6Addr, prefix: u8) -> u128 {
    let bits = u128::from(ip);
    if prefix == 0 {
        0
    } else {
        bits & (!0u128 << (128 - prefix))
    }
}

pub(crate) fn parse_bind(value: &str) -> Result<IpAddr, ConfigError> {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ConfigError::new("http.bind", Issue::InvalidValue));
    }
    value
        .parse::<IpAddr>()
        .map_err(|_| ConfigError::new("http.bind", Issue::InvalidValue))
}

pub(crate) fn normalize_host(field: &'static str, value: &str) -> Result<String, ConfigError> {
    let invalid = || ConfigError::new(field, Issue::InvalidValue);
    if value.is_empty()
        || value.len() > 253
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
        || value.contains(['*', '/', '?', '#', '@', '\\'])
    {
        return Err(invalid());
    }
    let lower = value.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        inner.parse::<Ipv6Addr>().map_err(|_| invalid())?;
        return Ok(lower);
    }
    if lower.contains(':') {
        return Err(invalid());
    }
    if lower.parse::<Ipv4Addr>().is_ok() {
        return Ok(lower);
    }
    let valid_dns = lower.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    });
    if !valid_dns {
        return Err(invalid());
    }
    Ok(lower)
}

pub(crate) fn parse_port(text: &str) -> Option<u16> {
    if text.is_empty() || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok()
}

pub(crate) fn normalize_origin(value: &str) -> Result<String, ConfigError> {
    let invalid = || ConfigError::new("http.allowed_origins", Issue::InvalidValue);
    if value.is_empty()
        || value.len() > 253
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid());
    }
    let lower = value.to_ascii_lowercase();
    let (scheme, authority) = lower.split_once("://").ok_or_else(invalid)?;
    if !matches!(scheme, "http" | "https") || authority.contains(['*', '/', '?', '#', '@', '\\']) {
        return Err(invalid());
    }
    let (host, port) = split_authority(authority).ok_or_else(invalid)?;
    let normalized_host = normalize_host("http.allowed_origins", host)?;
    if scheme == "http"
        && !matches!(
            normalized_host.as_str(),
            "localhost" | "127.0.0.1" | "[::1]"
        )
    {
        return Err(invalid());
    }
    Ok(match port {
        Some(443) if scheme == "https" => format!("{scheme}://{normalized_host}"),
        Some(80) if scheme == "http" => format!("{scheme}://{normalized_host}"),
        Some(port) => format!("{scheme}://{normalized_host}:{port}"),
        None => format!("{scheme}://{normalized_host}"),
    })
}

fn split_authority(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.starts_with('[') {
        if let Some((host, rest)) = authority.split_once("]:") {
            return Some((&authority[..host.len() + 1], Some(parse_port(rest)?)));
        }
        return Some((authority, None));
    }
    match authority.split_once(':') {
        Some((host, port)) => Some((host, Some(parse_port(port)?))),
        None => Some((authority, None)),
    }
}
