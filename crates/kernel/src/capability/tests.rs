use super::*;
use crate::KernelError;
use proptest::prelude::*;

#[test]
fn compatibility_requires_the_same_identity_and_a_supported_version() -> Result<(), KernelError> {
    let required = Requirement {
        capability: Capability {
            id: "a".parse()?,
            version: Version::new(1, 2, 3),
        },
        cardinality: Cardinality::Required,
    };
    for (name, version, accepted) in [
        ("a", Version::new(1, 2, 3), true),
        ("a", Version::new(1, 3, 0), true),
        ("a", Version::new(1, 2, 2), false),
        ("a", Version::new(2, 0, 0), false),
        ("b", Version::new(1, 2, 3), false),
    ] {
        let offer = Capability {
            id: name.parse()?,
            version,
        };
        assert_eq!(required.accepts(&offer), accepted);
    }
    Ok(())
}

proptest! {
    #[test]
    fn compatibility_respects_the_leftmost_nonzero_component(
        major in 0..4u32, minor in 0..4u32, patch in any::<u32>(),
        candidate_major in 0..4u32, candidate_minor in 0..4u32, candidate_patch in any::<u32>(),
    ) {
        let minimum = Version::new(major, minor, patch);
        let actual = Version::new(candidate_major, candidate_minor, candidate_patch);
        let expected = match (major, minor) {
            (0, 0) => actual == minimum,
            (0, _) => actual.major == 0 && actual.minor == minor && actual.patch >= patch,
            _ => candidate_major == major && (candidate_minor, candidate_patch) >= (minor, patch),
        };
        prop_assert!(minimum.satisfies(minimum));
        prop_assert_eq!(actual.satisfies(minimum), expected);
    }
}
