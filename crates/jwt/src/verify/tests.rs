use super::*;
use proptest::prelude::*;

fn claims() -> Claims {
    Claims {
        iss: "issuer".into(),
        aud: "api".into(),
        sub: "user".into(),
        jti: "unique-token-123".into(),
        iat: 100,
        nbf: 101,
        exp: 400,
        scope: "read orders.read".into(),
    }
}

#[test]
fn signed_claims_require_named_unique_fields_even_in_declaration_order() {
    let positional = r#"["issuer","api","user","unique-token-123",100,101,400,"read"]"#;
    assert!(serde_json::from_str::<Object<Claims>>(positional).is_err());
    let named = r#"{"iss":"issuer","aud":"api","sub":"user","jti":"unique-token-123","iat":100,"nbf":101,"exp":400,"scope":"read"}"#;
    assert!(serde_json::from_str::<Object<Claims>>(named).is_ok());
    let duplicate = named.replace('{', r#"{"sub":"user","#);
    assert!(serde_json::from_str::<Object<Claims>>(&duplicate).is_err());
}

#[test]
fn expiry_is_exclusive_and_activation_inclusive() {
    assert!(validate(claims(), 100).is_err());
    assert!(validate(claims(), 101).is_ok());
    assert!(validate(claims(), 399).is_ok());
    assert!(validate(claims(), 400).is_err());
    for scope in ["", "read read", "Read", "read  write", "*", "read\twrite"] {
        let mut item = claims();
        item.scope = scope.to_owned();
        assert!(validate(item, 200).is_err());
    }
}

#[test]
fn key_policy_rejects_short_weak_and_duplicate_material() {
    for len in [0, 1, 31, 32, 33, 64] {
        assert!(key(&URL_SAFE_NO_PAD.encode(vec![0; len])).is_err());
    }
    let value = URL_SAFE_NO_PAD.encode([0x58; 32]);
    let mut bytes = [0x66; 32];
    *bytes.first_mut().expect("固定長度") = 0x58;
    let x = URL_SAFE_NO_PAD.encode(bytes);
    let item = serde_json::json!({"kid":"one","x":x});
    let policy = |keys: Vec<serde_json::Value>| {
        Verifier::parse(
            &serde_json::json!({"issuer":"app","audience":"api","keys":keys}).to_string(),
        )
    };
    assert!(policy(vec![item.clone()]).is_ok());
    assert!(policy(vec![serde_json::json!(["one", x])]).is_err());
    assert!(policy(vec![item.clone(), serde_json::json!({"kid":"two","x":x})]).is_err());
    assert!(policy(vec![item, serde_json::json!({"kid":"one","x":value})]).is_err());
}

proptest! {
    #[test]
    fn time_checks_never_accept_invalid_intervals(iat in any::<u64>(),nbf in any::<u64>(),exp in any::<u64>(),now in any::<u64>()){
        let item=Claims{iat,nbf,exp,..claims()};
        prop_assert_eq!(validate(item,now).is_ok(),iat<=nbf && nbf<=now && now<exp && exp-iat<=300);
    }

    #[test]
    fn scope_rejects_whitespace_and_non_ascii(scope in proptest::collection::vec(any::<char>(),0..70)){
        let text=scope.into_iter().collect::<String>();
        if valid_scope(&text){
            prop_assert!(text.len()<=64 && text.bytes().all(|b|b.is_ascii_graphic()));
        }
    }
}
