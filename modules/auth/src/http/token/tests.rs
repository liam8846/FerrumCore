use super::*;
use proptest::prelude::*;

#[test]
fn issued_credentials_are_distinct_and_redacted() {
    let (value, key) = generate().expect("系統亂數");
    assert!(digest(&value) == Some(key));
    assert_ne!(value, generate().expect("獨立亂數").0);
    assert!(!format!("{value:?}").contains(value.expose_secret()));
    assert!(decode(&"A".repeat(64)).is_none());
}

proptest! {
    #[test]
    fn lowercase_hex_round_trips_exactly(bytes in any::<[u8;32]>()){
        let raw:String=bytes.iter().map(|b|format!("{b:02x}")).collect();
        prop_assert_eq!(decode(&raw),Some(bytes));
        prop_assert!(decode(&(raw+"0")).is_none());
    }
}
