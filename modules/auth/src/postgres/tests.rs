use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn database_ids_round_trip_only_in_the_positive_signed_range(value in any::<i64>()) {
        if value > 0 {
            prop_assert_eq!(positive(value).and_then(number), Ok(value));
        } else {
            prop_assert_eq!(positive(value), Err(AuthError::InvalidRecord));
        }
    }

    #[test]
    fn permission_parser_matches_storage_constraints(chars in prop::collection::vec(prop::sample::select(vec!['a', 'z', '0', '9', '_', '-', '.', '/', 'Z']), 0..71)) {
        let raw:String=chars.into_iter().collect();
        let valid = raw.len() <= 64 && raw.starts_with(|c:char|c.is_ascii_lowercase())
            && !raw.contains('/') && raw.to_ascii_lowercase() == raw;
        prop_assert_eq!(raw.parse::<Permission>().is_ok(),valid);
    }
}
