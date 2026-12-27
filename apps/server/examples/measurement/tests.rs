use super::*;

#[test]
fn crossover_balances_each_position_and_each_ordered_pair() {
    let rounds = (0..REPETITIONS).map(order).collect::<Vec<_>>();
    assert_eq!(rounds.len(), 8);
    for mode in MODES {
        for position in 0..MODES.len() {
            let at_position = rounds
                .iter()
                .filter(|modes| modes.get(position) == Some(&mode));
            assert_eq!(at_position.count(), 2);
        }
        for other in MODES {
            let transitions = rounds
                .iter()
                .flat_map(|modes| modes.windows(2))
                .filter(|pair| pair.first() == Some(&mode) && pair.last() == Some(&other));
            assert_eq!(transitions.count(), if other == mode { 0 } else { 2 });
        }
    }
}
