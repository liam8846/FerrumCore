use super::*;
use std::collections::BTreeSet;

#[test]
fn retries_never_replay_a_conflict_or_an_ambiguous_commit() {
    use Failure::*;
    let mut codes = BTreeSet::new();
    for failure in [
        Budget,
        Saturated,
        Timeout,
        Duplicate,
        Relation,
        Constraint,
        Serialization,
        Deadlock,
        Denied,
        NotFound,
        Incompatible,
        Unavailable,
        Rollback,
        CommitUnknown,
    ] {
        let info = failure.metadata();
        assert!(codes.insert(info.code().as_str()));
        match failure {
            Rollback | CommitUnknown => assert_eq!(info.retry(), Retry::VerifyFirst),
            Serialization | Deadlock | Saturated | Timeout | Unavailable => {
                assert_eq!(info.retry(), Retry::Conditional)
            }
            _ => assert_eq!(info.retry(), Retry::Never),
        }
    }
}
