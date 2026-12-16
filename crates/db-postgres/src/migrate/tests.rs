use super::*;

#[test]
fn malformed_history_cannot_be_treated_as_success() {
    for version in [-1, 0, i64::MAX] {
        assert!(decode("demo", version, vec![0; 32], true).is_err());
    }
    assert!(decode("demo", 1, vec![0; 33], true).is_err());
    assert!(decode("Demo", 1, vec![0; 32], true).is_err());
    assert!(decode("demo", 1, vec![0; 32], false).is_ok_and(|row| !row.succeeded));
    assert!(ensure_one(0).is_err());
    assert!(ensure_one(2).is_err());
    assert!(ensure_one(1).is_ok());
}
