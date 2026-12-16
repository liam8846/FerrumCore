use super::*;
use proptest::prelude::*;

#[test]
fn every_transition_requires_an_explicit_edge() {
    use ModuleState::*;
    let allowed: &[(ModuleState, &[ModuleState])] = &[
        (Discovered, &[Registered, Failed]),
        (Registered, &[Disabled, Validated, Failed]),
        (Disabled, &[]),
        (Validated, &[Prepared, Failed]),
        (Prepared, &[Active, Stopped, Failed]),
        (Active, &[Degraded, Draining, Failed]),
        (Degraded, &[Active, Draining, Failed]),
        (Draining, &[Stopped, Failed]),
        (Stopped, &[Released, Failed]),
        (Released, &[]),
        (Failed, &[Stopped]),
    ];
    for &(current, targets) in allowed {
        for &(next, _) in allowed {
            assert_eq!(
                current.permits(next),
                targets.contains(&next),
                "{current:?} → {next:?}"
            );
        }
    }
}

#[test]
fn generation_never_wraps_or_starts_at_zero() {
    assert_eq!(GenerationId::FIRST.get(), 1);
    assert_eq!(GenerationId(NonZeroU64::MAX).next(), None);
}

proptest! {
    #[test]
    fn generations_are_strictly_consecutive(n in 1..u64::MAX) {
        let id = GenerationId(NonZeroU64::new(n).expect("範圍排除零"));
        prop_assert_eq!(id.next().map(GenerationId::get), Some(n + 1));
    }
}
