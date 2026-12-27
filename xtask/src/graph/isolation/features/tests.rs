use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn empty_names_and_delimiters_never_become_features(n in 0usize..24,split in 0usize..4){
        let tail="a".repeat(n);
        let field=match split{0=>format!(",{tail}"),1=>format!("{tail},"),2=>format!("{tail} b"),_=>format!("{tail}|b")};
        let input=format!("example v1.0.0|MIT|{field}");
        prop_assert!(validate(&input,false).is_err());
    }
}
