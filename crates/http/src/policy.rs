use std::net::{IpAddr, Ipv6Addr};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
};
use ferrum_config::IpNet;

#[cfg(test)]
mod tests;

const MAX_FORWARDED_HOPS: usize = 16;

/// 本次 HTTP 請求經過可信代理驗證後的來源與連線資訊。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClientInfo {
    peer_ip: IpAddr,
    client_ip: IpAddr,
    https: bool,
    trusted_proxy: bool,
    pub(crate) proxy_fallback: bool,
}

impl ClientInfo {
    /// 實際建立 TCP 連線的對端位址。
    pub fn peer_ip(&self) -> IpAddr {
        self.peer_ip
    }

    /// 經可信代理驗證後推導的真實用戶端位址；未經可信代理時等同 `peer_ip`。
    pub fn client_ip(&self) -> IpAddr {
        self.client_ip
    }

    /// 對外連線是否由可信代理確認使用 HTTPS。
    pub fn is_https(&self) -> bool {
        self.https
    }

    /// 直接連線來源是否命中設定的 `http.trusted_proxies`。
    pub fn is_trusted_proxy(&self) -> bool {
        self.trusted_proxy
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OriginPolicy {
    None,
    SameOrigin,
    AllowCors(String),
    Preflight(String),
}

pub(crate) fn resolve_client(
    peer_ip: IpAddr,
    headers: &HeaderMap,
    trusted: &[IpNet],
) -> ClientInfo {
    let is_trusted = |ip: IpAddr| trusted.iter().any(|net| net.contains(ip));
    if !is_trusted(peer_ip) {
        return ClientInfo {
            peer_ip,
            client_ip: peer_ip,
            https: false,
            trusted_proxy: false,
            proxy_fallback: false,
        };
    }
    let forwarded = forwarded_client(headers, is_trusted);
    let https = forwarded_https(headers);
    ClientInfo {
        peer_ip,
        client_ip: forwarded.unwrap_or(peer_ip),
        proxy_fallback: forwarded.is_none(),
        https,
        trusted_proxy: true,
    }
}

fn forwarded_client(headers: &HeaderMap, is_trusted: impl Fn(IpAddr) -> bool) -> Option<IpAddr> {
    let mut hops = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        let text = value.to_str().ok()?;
        for part in text.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() || hops.len() >= MAX_FORWARDED_HOPS {
                return None;
            }
            hops.push(trimmed.parse::<IpAddr>().ok()?);
        }
    }
    if hops.is_empty() {
        return None;
    }
    hops.iter()
        .rev()
        .find(|ip| !is_trusted(**ip))
        .copied()
        .or_else(|| hops.first().copied())
}

fn forwarded_https(headers: &HeaderMap) -> bool {
    let mut all = headers.get_all("x-forwarded-proto").iter();
    let Some(first) = all.next().and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if all.next().is_some() {
        return false;
    }
    first.trim().eq_ignore_ascii_case("https")
}

pub(crate) fn valid_host(request: &Request<Body>, allowed_hosts: &[String]) -> Option<String> {
    let value = authority_value(request)?;
    let (host, port) = split_host_header(value)?;
    let lower = host.to_ascii_lowercase();
    if !allowed_hosts.iter().any(|allowed| allowed == &lower) {
        return None;
    }
    Some(match port {
        Some(port) => format!("{lower}:{port}"),
        None => lower,
    })
}

fn authority_value(request: &Request<Body>) -> Option<&str> {
    let mut all = request.headers().get_all(header::HOST).iter();
    let first = all.next();
    if all.next().is_some() {
        return None;
    }
    #[cfg(feature = "http2")]
    if request.version() == axum::http::Version::HTTP_2 {
        let authority = request.uri().authority()?.as_str();
        if !matches!(request.uri().scheme_str(), Some("http" | "https"))
            || authority.contains('@')
            || first.is_some_and(|host| !host.as_bytes().eq_ignore_ascii_case(authority.as_bytes()))
        {
            return None;
        }
        return Some(authority);
    }
    if request.uri().authority().is_some() || request.uri().scheme().is_some() {
        return None;
    }
    first?.to_str().ok()
}

fn split_host_header(value: &str) -> Option<(&str, Option<u16>)> {
    if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    if value.starts_with('[') {
        if let Some((host, port)) = value.split_once("]:") {
            let inner = host.strip_prefix('[')?;
            inner.parse::<Ipv6Addr>().ok()?;
            return Some((&value[..host.len() + 1], Some(parse_port(port)?)));
        }
        let inner = value.strip_prefix('[')?.strip_suffix(']')?;
        inner.parse::<Ipv6Addr>().ok()?;
        return Some((value, None));
    }
    match value.split_once(':') {
        Some((name, port)) => Some((name, Some(parse_port(port)?))),
        None => Some((value, None)),
    }
}

fn parse_port(port: &str) -> Option<u16> {
    if port.is_empty() || port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    port.parse::<u16>().ok()
}

pub(crate) fn check_origin(
    headers: &HeaderMap,
    request_host: &str,
    client: &ClientInfo,
    allowed_origins: &[String],
    is_options: bool,
) -> Result<OriginPolicy, StatusCode> {
    let mut all = headers.get_all(header::ORIGIN).iter();
    let Some(raw) = all.next() else {
        return Ok(OriginPolicy::None);
    };
    if all.next().is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    let origin = raw
        .to_str()
        .ok()
        .and_then(normalize_request_origin)
        .ok_or(StatusCode::FORBIDDEN)?;
    let scheme = if client.is_https() { "https" } else { "http" };
    let self_origin = normalize_request_origin(&format!("{scheme}://{request_host}"))
        .ok_or(StatusCode::FORBIDDEN)?;
    if origin == self_origin && !is_options {
        return Ok(OriginPolicy::SameOrigin);
    }
    if !allowed_origins.iter().any(|allowed| allowed == &origin) {
        return Err(StatusCode::FORBIDDEN);
    }
    if is_options {
        Ok(OriginPolicy::Preflight(origin))
    } else {
        Ok(OriginPolicy::AllowCors(origin))
    }
}

fn normalize_request_origin(value: &str) -> Option<String> {
    if value.is_empty()
        || value.len() > 253
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let (scheme, authority) = lower.split_once("://")?;
    if !matches!(scheme, "http" | "https")
        || authority.is_empty()
        || authority.contains(['*', '/', '?', '#', '@', '\\'])
    {
        return None;
    }
    let (host, port) = split_host_header(authority)?;
    Some(match port {
        Some(443) if scheme == "https" => format!("{scheme}://{host}"),
        Some(80) if scheme == "http" => format!("{scheme}://{host}"),
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

pub(crate) fn apply_cors_headers(
    headers: &mut HeaderMap,
    origin: &str,
    methods: Option<&str>,
    credentials: bool,
) -> bool {
    let Ok(origin_header) = HeaderValue::from_str(origin) else {
        return false;
    };
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin_header);
    vary(headers, "Origin");
    if credentials {
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
    }
    if let Some(methods) = methods
        && let Ok(method_header) = HeaderValue::from_str(methods)
    {
        headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, method_header);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(if credentials {
                "content-type, accept-language, authorization, x-csrf-protection"
            } else {
                "content-type, accept-language, authorization"
            }),
        );
        vary(headers, "Access-Control-Request-Method");
        vary(headers, "Access-Control-Request-Headers");
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
    }
    true
}

pub(crate) fn vary(headers: &mut HeaderMap, field: &'static str) {
    let present = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|name| name.trim() == "*" || name.trim().eq_ignore_ascii_case(field));
    if !present {
        headers.append(header::VARY, HeaderValue::from_static(field));
    }
}
