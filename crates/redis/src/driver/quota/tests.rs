use super::{Quota, field};
use proptest::prelude::*;
use std::net::Ipv4Addr;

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
        prop_assert_eq!(field(ip.into()),field(ip.to_ipv6_mapped().into()));
    }
}

#[test]
fn quotas_have_distinct_names_and_refill_within_ttl() {
    assert_ne!(Quota::Source.policy().0, Quota::Login.policy().0);
    for (_, rate, burst) in [Quota::Login.policy(), Quota::Source.policy()] {
        assert!(rate > 0 && burst > 0 && burst < 60 * rate);
    }
}
