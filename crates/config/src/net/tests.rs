use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::*;
use proptest::prelude::*;

#[test]
fn proxy_union_rejects_mapped_addresses_and_overlapping_global_sets() -> Result<(), ConfigError> {
    for group in [
        "",
        "::/0",
        "0.0.0.0/0",
        "2001:db8::1/1 8000::/1",
        "128.0.0.0/1 64.0.0.0/2 10.1.2.3/2 10.0.0.1/32",
        "::ffff:0:0/96",
        "::ffff:0:0/97 ::ffff:8000:0/97",
        "::ffff:0:0/97 128.0.0.0/1",
    ] {
        let nets = group
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<IpNet>, _>>()?;
        assert!(!IpNet::restricted_proxies(&nets), "{group}");
    }
    for group in [
        "10.0.0.1/32 ::1/128 192.168.0.0/16",
        "0.0.0.0/2 128.0.0.0/1",
        "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/128",
    ] {
        let nets = group
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<IpNet>, _>>()?;
        assert!(IpNet::restricted_proxies(&nets), "{group}");
    }
    Ok(())
}

proptest! {
    #[test]
    fn missing_one_block_is_detected_even_with_duplicate_neighbors(
        prefix in 1u8..=7, omitted in 0usize..128, ip in any::<u32>()
    ) {
        let count = 1usize << prefix;
        let mut blocks: Vec<_> = (0..count).map(|n| {
            let host = ip & (u32::MAX >> prefix);
            let addr = Ipv4Addr::from((n as u32) << (32 - prefix) | host);
            format!("{addr}/{prefix}").parse::<IpNet>().expect("有效測試網段")
        }).collect();
        prop_assert!(!IpNet::restricted_proxies(&blocks));
        blocks.swap_remove(omitted % count);
        blocks.extend_from_within(..);
        prop_assert!(IpNet::restricted_proxies(&blocks));
    }
}

#[test]
fn cidr_matching_handles_ipv4_ipv6_and_zero_prefix() -> Result<(), ConfigError> {
    let loopback_v4: IpNet = "127.0.0.1/32".parse()?;
    assert!(loopback_v4.contains(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(!loopback_v4.contains(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))));
    assert!(!loopback_v4.contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));

    let lan_v4: IpNet = "10.24.5.9/16".parse()?;
    assert_eq!(lan_v4.to_string(), "10.24.0.0/16");
    assert!(lan_v4.contains(IpAddr::V4(Ipv4Addr::new(10, 24, 255, 254))));
    assert!(!lan_v4.contains(IpAddr::V4(Ipv4Addr::new(10, 25, 0, 1))));

    let any_v4: IpNet = "0.0.0.0/0".parse()?;
    assert!(any_v4.contains(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));

    let loopback_v6: IpNet = "::1/128".parse()?;
    assert!(loopback_v6.contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(!loopback_v6.contains(IpAddr::V6(Ipv6Addr::UNSPECIFIED)));

    for invalid in [
        "127.0.0.1",
        "127.0.0.1/33",
        "127.0.0.1/01",
        "127.0.0.1/+1",
        "::1/129",
        " 127.0.0.1/32",
        "localhost/32",
    ] {
        assert!(invalid.parse::<IpNet>().is_err(), "{invalid}");
    }
    Ok(())
}

#[test]
fn host_and_origin_validation_enforces_strict_boundaries() -> Result<(), ConfigError> {
    assert_eq!(
        normalize_host("http.allowed_hosts", "API.Example.COM")?,
        "api.example.com"
    );
    assert_eq!(normalize_host("http.allowed_hosts", "[::1]")?, "[::1]");
    for bad_host in [
        "",
        "*",
        "*.example.com",
        "api.example.com:8080",
        "api.example.com/path",
        "-bad.example.com",
        "::1",
    ] {
        assert!(
            normalize_host("http.allowed_hosts", bad_host).is_err(),
            "{bad_host}"
        );
    }
    assert_eq!(
        normalize_origin("HTTPS://App.Example.com:8443")?,
        "https://app.example.com:8443"
    );
    assert_eq!(
        normalize_origin("http://localhost:5173")?,
        "http://localhost:5173"
    );
    for bad_origin in [
        "*",
        "https://*",
        "http://app.example.com",
        "https://app.example.com/",
        "https://user@app.example.com",
        "https://app.example.com?a=1",
        "https://app.example.com:0",
    ] {
        assert!(normalize_origin(bad_origin).is_err(), "{bad_origin}");
    }
    Ok(())
}
