use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::*;

#[test]
fn trusted_proxy_extracts_rightmost_untrusted_client_and_ignores_spoofed_headers() {
    let proxy = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let untrusted = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10));
    let nets: Vec<IpNet> = vec!["127.0.0.1/32".parse().expect("合法網段")];
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_static("1.1.1.1, 203.0.113.5, 127.0.0.1"),
    );
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    let direct = resolve_client(untrusted, &headers, &nets);
    assert_eq!(direct.client_ip(), untrusted);
    assert!(!direct.is_https());
    assert!(!direct.is_trusted_proxy());
    for ip in ["2001:db8::10", "::ffff:127.0.0.1"] {
        let ip = ip.parse().expect("有效 IPv6");
        let forged = resolve_client(ip, &headers, &nets);
        assert_eq!(forged.client_ip(), ip);
        assert!(!forged.is_https());
        assert!(!forged.is_trusted_proxy());
    }
    let proxied = resolve_client(proxy, &headers, &nets);
    assert_eq!(
        proxied.client_ip(),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5))
    );
    assert!(proxied.is_https());
    assert!(proxied.is_trusted_proxy());
    let mut bad = HeaderMap::new();
    bad.insert("x-forwarded-for", HeaderValue::from_static("not-an-ip"));
    bad.append("x-forwarded-proto", HeaderValue::from_static("https"));
    bad.append("x-forwarded-proto", HeaderValue::from_static("https"));
    let fallback = resolve_client(proxy, &bad, &nets);
    assert_eq!(fallback.client_ip(), proxy);
    assert!(!fallback.is_https());
}

#[test]
fn host_and_origin_policies_enforce_allowlists_and_same_origin() {
    let hosts = vec!["api.example.com".to_owned(), "[::1]".to_owned()];
    let request = Request::get("/api/v1/echo")
        .header(header::HOST, "API.Example.COM:8443")
        .body(Body::empty())
        .expect("測試請求");
    assert_eq!(
        valid_host(&request, &hosts),
        Some(("API.Example.COM", Some(8443)))
    );
    let v6 = Request::get("/api/v1/echo")
        .header(header::HOST, "[::1]:3000")
        .body(Body::empty())
        .expect("測試請求");
    assert_eq!(valid_host(&v6, &hosts), Some(("[::1]", Some(3000))));
    let client_https = ClientInfo {
        peer_ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
        client_ip: IpAddr::V6(Ipv6Addr::LOCALHOST),
        https: true,
        trusted_proxy: true,
        proxy_fallback: false,
    };
    let mut same = HeaderMap::new();
    same.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://api.example.com:8443"),
    );
    assert_eq!(
        check_origin(
            &same,
            "api.example.com",
            Some(8443),
            &client_https,
            &[],
            false
        ),
        Ok(OriginPolicy::SameOrigin)
    );
    assert_eq!(
        check_origin(
            &same,
            "api.example.com",
            Some(8443),
            &client_https,
            &["https://app.example.com".to_owned()],
            false
        ),
        Ok(OriginPolicy::SameOrigin)
    );
    let mut cors = HeaderMap::new();
    cors.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://app.example.com"),
    );
    assert_eq!(
        check_origin(
            &cors,
            "api.example.com",
            None,
            &client_https,
            &["https://app.example.com".to_owned()],
            true
        ),
        Ok(OriginPolicy::Preflight(
            "https://app.example.com".to_owned()
        ))
    );
    assert_eq!(
        check_origin(&cors, "api.example.com", None, &client_https, &[], false),
        Err(StatusCode::FORBIDDEN)
    );
}
