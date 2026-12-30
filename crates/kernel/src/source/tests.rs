use super::*;
use proptest::prelude::*;
use std::net::{Ipv4Addr, Ipv6Addr};

proptest! {
    #[test]
    fn mapped_ipv4_uses_the_native_identity(bytes in any::<[u8; 4]>()) {
        let ip = Ipv4Addr::from(bytes);
        prop_assert_eq!(
            SourceIdentity::new(ip.into()),
            SourceIdentity::new(ip.to_ipv6_mapped().into()),
        );
    }

    #[test]
    fn ipv6_hosts_share_only_their_approved_prefix(
        prefix in any::<u64>(),
        left in any::<u64>(),
        right in any::<u64>(),
    ) {
        let address = |host| Ipv6Addr::from((u128::from(prefix) << 64) | u128::from(host));
        let identity = SourceIdentity::new(address(left).into());
        prop_assert_eq!(identity, SourceIdentity::new(address(right).into()));
        prop_assert_eq!(identity.address(), IpAddr::V6(address(0)));
    }
}

#[test]
fn different_ipv6_prefixes_and_ipv4_sources_remain_distinct() {
    let first = SourceIdentity::new("2001:db8:1::1".parse().expect("第一個 IPv6 位址"));
    let second = SourceIdentity::new("2001:db8:2::1".parse().expect("第二個 IPv6 位址"));
    let v4 = SourceIdentity::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)));
    assert_ne!(first, second);
    assert_ne!(first, v4);
    assert_ne!(second, v4);
}
