use super::*;
use proptest::prelude::*;

#[test]
fn timeouts_are_strict_at_the_boundary() -> Result<(), ValidationErrors> {
    for raw in [
        "0s",
        "0ms",
        "01s",
        "+1s",
        "-2ms",
        "2.1s",
        "1",
        "ms",
        " 1s",
        "1S",
        "300001ms",
        "301s",
        "18446744073709551615s",
    ] {
        assert!(parse_timeout("x", raw).is_err());
    }
    assert_eq!(parse_timeout("x", "1ms")?, Duration::from_millis(1));
    assert_eq!(
        parse_timeout("x", "299999ms")?,
        Duration::from_millis(299_999)
    );
    assert_eq!(parse_timeout("x", "300000ms")?, Duration::from_secs(300));
    Ok(())
}

proptest! {
    #[test]
    fn unit_conversion_preserves_the_deadline(seconds in 1u64..=300) {
        let s = parse_timeout("x", &format!("{seconds}s"));
        let ms = parse_timeout("x", &format!("{}ms", seconds * 1_000));
        prop_assert_eq!(&s, &ms);
        prop_assert_eq!(s, Ok(Duration::from_secs(seconds)));
    }
}
