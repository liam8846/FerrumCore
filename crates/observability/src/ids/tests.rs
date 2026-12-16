use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn independent_entropy_preserves_time_and_identifier_formats(
        millis in 0u64..(1<<48), random in any::<[u8;10]>(), trace in any::<[u8;16]>()
    ){
        let ids=Identifiers::from_parts(millis,random,trace).expect("有效的時間範圍");
        prop_assert_eq!(ids.request.get_version_num(),7);
        prop_assert_eq!(ids.trace.get_version_num(),4);
        prop_assert_eq!(ids.request.as_u128()>>80,u128::from(millis));
        prop_assert_eq!(ids.trace_id().len(),32);
        prop_assert!(ids.trace_id().bytes().all(|c|c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }
}

#[test]
fn deterministic_ids_keep_version_and_variant_bits() -> Result<(), IdError> {
    let ids = Identifiers::from_parts(0, [0; 10], [0; 16])?;
    assert_eq!(ids.request_id(), "00000000-0000-7000-8000-000000000000");
    assert_eq!(ids.trace_id(), "00000000000040008000000000000000");
    assert!(Identifiers::from_parts(1 << 48, [0; 10], [0; 16]).is_err());
    assert!(Identifiers::from_parts((1 << 48) - 1, [0; 10], [0; 16]).is_ok());
    Ok(())
}
