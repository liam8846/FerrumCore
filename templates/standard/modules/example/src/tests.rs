use super::*;
use proptest::prelude::*;

#[test]
fn module_identity_is_stable() -> Result<(), KernelError> {
    assert_eq!(descriptor()?.id().as_str(), "example");
    Ok(())
}

proptest! {
    #[test]
    fn names_preserve_valid_characters_and_never_leak_invalid_values(
        chars in proptest::collection::vec(prop_oneof![Just(' '),Just('A'),Just('梅'),any::<char>()],0..76)
    ){
        let name=chars.iter().collect::<String>();
        let valid=(1..=64).contains(&chars.len()) && !name.starts_with(' ') && !name.ends_with(' ')
            && !name.contains("  ") && chars.iter().all(|c|c.is_alphanumeric() || *c==' ');
        let result=greet(&name);
        prop_assert_eq!(result.is_ok(),valid);
        match result {
            Ok(message)=>prop_assert_eq!(message,format!("你好，{name}！")),
            Err(report)=>prop_assert_eq!(report.fields().first().map(|field|field.path()),Some("name")),
        }
    }
}

#[test]
fn valid_names_preserve_case_and_unicode() -> Result<(), ValidationErrors> {
    for name in ["小明", "Jo Li", "Ada", "範例 1", &"文".repeat(64)] {
        assert_eq!(greet(name)?, format!("你好，{name}！"));
    }
    Ok(())
}

#[test]
fn errors_do_not_echo_untrusted_input() {
    for name in ["", "  ", "a  b", "intro\n", "<test>", &"界".repeat(65)] {
        let report = greet(name).expect_err("不合法名稱應被拒絕");
        assert_eq!(report.fields().len(), 1);
        let field = report.fields().first().expect("應指出欄位");
        assert_eq!(field.path(), "name");
        assert_eq!(field.code().as_str(), "example.invalid_name");
    }
}

#[test]
fn custom_prefix_config_validates_and_formats_safely() -> Result<(), ValidationErrors> {
    let config = ExampleConfig::new(Some("早安".into()))?;
    assert_eq!(
        greet_with(config.greeting_prefix(), "小明")?,
        "早安，小明！"
    );
    assert!(ExampleConfig::new(Some("  ".into())).is_err());
    assert!(ExampleConfig::new(Some("bad\n".into())).is_err());
    assert!(ExampleConfig::new(Some("a".repeat(33))).is_err());
    Ok(())
}
