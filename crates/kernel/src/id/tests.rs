use super::*;
use proptest::prelude::*;

#[test]
fn size_limits_are_inclusive() {
    for size in [63, 64, 65, 127, 128, 129] {
        let name = "a".repeat(size);
        assert_eq!(name.parse::<ModuleId>().is_ok(), size <= 64);
        assert_eq!(name.parse::<CapabilityId>().is_ok(), size <= 128);
    }
}

#[test]
fn invalid_input_is_rejected_without_disclosure() {
    for value in [
        "", "_name", "a_", "a__b", "a.", ".a", "a..b", "a.2", "a.b_", "帳號", "1a", "a\0", "a b",
        "a-b",
    ] {
        assert_eq!(value.parse::<ModuleId>(), Err(KernelError::InvalidModuleId));
        assert_eq!(
            value.parse::<CapabilityId>(),
            Err(KernelError::InvalidCapabilityId)
        );
    }
    let failure = "Private_input"
        .parse::<ModuleId>()
        .expect_err("大寫開頭必須拒絕");
    assert!(!format!("{failure:?} {failure}").contains("Private_input"));
}

#[test]
fn only_capabilities_can_have_namespaces() -> Result<(), KernelError> {
    assert!("account.read_2".parse::<ModuleId>().is_err());
    let id: CapabilityId = "account.read_2".parse()?;
    assert_eq!(id.as_str(), "account.read_2");
    assert_eq!(id.to_string(), "account.read_2");
    Ok(())
}

proptest! {
    #[test]
    fn lowercase_identifiers_round_trip(bytes in prop::collection::vec(b'a'..=b'z', 1..=64)) {
        let raw: String = bytes.into_iter().map(char::from).collect();
        let module = raw.parse::<ModuleId>().expect("小寫模組名稱應合法");
        let capability = raw.parse::<CapabilityId>().expect("小寫能力名稱應合法");
        prop_assert_eq!(module.to_string(), raw.as_str());
        prop_assert_eq!(capability.as_str(), module.as_str());
    }

    #[test]
    fn untrusted_input_is_never_silently_normalized(chars in prop::collection::vec(any::<char>(), 0..140)) {
        let raw: String = chars.into_iter().collect();
        if let Ok(id) = raw.parse::<ModuleId>() {
            prop_assert!(raw.is_ascii() && !raw.contains('.') && raw.len() <= 64);
            prop_assert_eq!(id.as_str(), raw.as_str());
        }
        if let Ok(id) = raw.parse::<CapabilityId>() {
            prop_assert!(raw.is_ascii() && raw.len() <= 128);
            prop_assert_eq!(id.as_str(), raw.as_str());
        }
    }
}
