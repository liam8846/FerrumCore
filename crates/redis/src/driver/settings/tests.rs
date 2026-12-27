use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn process_roles_match_only_the_designated_run_id(index in 0usize..40) {
        let process = "a".repeat(40);
        let user = format!("fc_{process}");
        let epoch = "3".repeat(32);
        let credential = "b".repeat(64);
        let repeated = epoch.repeat(2);
        let disclosed = format!("{process}{}", "0".repeat(24));
        let mut other = process.clone();
        other.replace_range(index..=index,"f");
        prop_assert!(Generation::parse(&user, &process, &epoch, &credential).is_ok());
        prop_assert!(Generation::parse(&user, &other, &epoch, &credential).is_err());
        prop_assert!(Generation::parse(&user, &process, &epoch, &process).is_err());
        prop_assert!(Generation::parse(&user, &process, &epoch, &epoch).is_err());
        prop_assert!(Generation::parse(&user, &process, &epoch, &repeated).is_err());
        prop_assert!(Generation::parse(&user, &process, &epoch, &disclosed).is_err());
        prop_assert!(Generation::parse(&user, &process, &epoch.to_uppercase().replace('3',"G"), &credential).is_err());
    }

    #[test]
    fn line_controls_never_enter_credentials(byte in 0_u8..=32) {
        let raw = format!("{}{}a","x".repeat(16),char::from(byte));
        prop_assert!(password(&SecretString::from(raw)).is_err());
    }

    #[test]
    fn accepted_acl_identifiers_are_bounded(chars in proptest::collection::vec(any::<char>(),0..81)) {
        let text: String=chars.into_iter().collect();
        if valid_user(&text) {
            prop_assert!(!text.is_empty() && text.len()<=48 && text.is_ascii() && text!="default");
        }
    }
}

#[test]
fn default_role_and_multiple_lines_are_rejected() {
    assert!(!valid_user("default"));
    assert!(valid_user("ferrum_service"));
    for (tail, allowed) in [
        ("", true),
        ("\n", true),
        ("\r\n", true),
        ("\n\n", false),
        ("\r", false),
    ] {
        let value = SecretString::from(format!("{}{tail}", "x".repeat(16)));
        assert_eq!(password(&value).is_ok(), allowed);
    }
}
