use super::*;
use proptest::prelude::*;

#[test]
fn unchanged_packages_cannot_mask_a_removed_or_expanded_driver_feature() -> io::Result<()> {
    for (name, version, features) in [
        (
            "redis",
            "1.8.5",
            "acl,aio,bytes,tls-rustls,tokio-comp,tokio-rustls-comp",
        ),
        ("jsonwebtoken", "12.0.0", "rust_crypto"),
        ("rustix", "1.1.7", "std,alloc,fs"),
        ("ed25519-dalek", "3.0.0", "default,fast,zeroize,pkcs8"),
    ] {
        let license = if name == "rustix" {
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT"
        } else {
            "MIT"
        };
        let input = format!("{name} v{version}|{license}|");
        for (features, valid) in [
            (features.to_owned(), true),
            (format!("{features},unexpected"), false),
            (String::new(), false),
        ] {
            let raw = format!("{input}{features}");
            let mut problems = Vec::new();
            check_drivers(&validate(&raw, false)?, &mut problems);
            assert_eq!(problems.is_empty(), valid);
        }
    }
    Ok(())
}

proptest! {
    #[test]
    fn empty_names_and_delimiters_never_become_features(n in 0usize..24,split in 0usize..4){
        let tail="a".repeat(n);
        let field=match split{0=>format!(",{tail}"),1=>format!("{tail},"),2=>format!("{tail} b"),_=>format!("{tail}|b")};
        let input=format!("example v1.0.0|MIT|{field}");
        prop_assert!(validate(&input,false).is_err());
    }
}
