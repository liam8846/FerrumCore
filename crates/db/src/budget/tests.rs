use super::*;
use crate::Engine;
use proptest::prelude::*;

#[test]
fn only_supported_versions_and_bounded_pools_are_accepted() {
    let time = Duration::from_secs(2);
    for (pool, wait, a, b) in [
        (0, 0, time, time),
        (257, 0, time, time),
        (4, 1025, time, time),
        (1, 0, Duration::ZERO, time),
        (1, 0, time, time / 2),
        (1, 1, time, Duration::from_secs(61)),
    ] {
        assert_eq!(PoolBudget::new(pool, wait, a, b), Err(Failure::Budget));
    }
    let budget = PoolBudget::new(256, 1024, time, time).expect("合法邊界");
    assert_eq!(budget.admissions(), 1280);
    assert_eq!(budget.maximum(), 256);
    assert_eq!(budget.acquire(), time);
    assert_eq!(budget.operation(), time);
    assert!(budget.check_node(u32::MAX, u32::MAX, u32::MAX, 1).is_err());
    for (version, accepted) in [
        (179999, false),
        (180000, true),
        (180007, true),
        (189999, true),
        (190000, false),
    ] {
        assert_eq!(Engine::Postgres18.accepts(version), accepted);
    }
}

proptest! {
    #[test]
    fn capacity_counts_every_generation_and_all_reserved_connections(
        max in 1u16..=256, waiting in 0u16..=1024, copies in 0u32..=16,generations in 0u32..=4,
        reserved in 0u32..=64,total in 0u32..=10000){
        let limit=Duration::from_secs(1);
        let budget=PoolBudget::new(max,waiting,limit,limit).expect("合法的預算");
        let fits=copies>0 && generations>0 && reserved>0 && u32::from(max)*copies*generations+reserved<=total;
        prop_assert_eq!(budget.check_node(total,copies,generations,reserved).is_ok(),fits);
        prop_assert_eq!(budget.admissions(),usize::from(max)+usize::from(waiting));
    }
}
