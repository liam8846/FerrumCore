use super::{Quota, field};
use ferrum_kernel::SourceIdentity;
use proptest::prelude::*;
use std::net::{Ipv4Addr, Ipv6Addr};

proptest! {
    #[test]
    fn admits_only_confirmed_debits_and_denies_all_unknown_codes(code in any::<i64>()) {
        let result = super::outcome(code);
        prop_assert_eq!(result == Ok(true), code == 1);
        prop_assert_eq!(result == Ok(false), code == 0);
        prop_assert_eq!(result == Err(crate::RedisError::CountMismatch), code == -4);
        if !matches!(code, -4 | -3 | -1 | 0 | 1) {
            prop_assert_eq!(result, Err(crate::RedisError::Unknown));
        }
    }
}

proptest! {
    #[test]
    fn mapped_sources_share_one_budget(bytes in any::<[u8;4]>()) {
        let ip=Ipv4Addr::from(bytes);
        prop_assert_eq!(
            field(SourceIdentity::new(ip.into())),
            field(SourceIdentity::new(ip.to_ipv6_mapped().into())),
        );
    }

    #[test]
    fn ipv6_hosts_in_one_prefix_share_one_budget(
        prefix in any::<u64>(),
        left in any::<u64>(),
        right in any::<u64>(),
    ) {
        let address = |host| Ipv6Addr::from((u128::from(prefix) << 64) | u128::from(host));
        prop_assert_eq!(
            field(SourceIdentity::new(address(left).into())),
            field(SourceIdentity::new(address(right).into())),
        );
    }
}

#[test]
fn unrelated_sources_keep_collision_resistant_fields() {
    let victim = SourceIdentity::new(Ipv4Addr::new(192, 0, 2, 1).into());
    let attacker = SourceIdentity::new(Ipv4Addr::new(198, 51, 100, 73).into());
    let prefix = SourceIdentity::new("2001:db8:ffff::1".parse().expect("IPv6 攻擊來源"));
    assert_eq!(field(victim).len(), 32);
    assert_ne!(field(victim), field(attacker));
    assert_ne!(field(victim), field(prefix));
    assert_ne!(field(attacker), field(prefix));
}

#[test]
fn quotas_have_distinct_names_and_refill_within_ttl() {
    assert_ne!(Quota::Source.policy().0, Quota::Login.policy().0);
    for (_, rate, burst) in [Quota::Login.policy(), Quota::Source.policy()] {
        assert!(rate > 0 && burst > 0 && burst < 60 * rate);
    }
}
