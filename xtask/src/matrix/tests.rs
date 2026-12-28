use super::*;
use proptest::prelude::*;

#[test]
fn both_plans_retain_their_exact_cargo_scope() {
    for (kind, step) in [(Matrix::Workspace, WORKSPACE), (Matrix::Standard, STANDARD)] {
        let shard = Shard {
            matrix: kind,
            index: 2,
            workers: 3,
            jobs: 2,
        };
        let command = shard.command(Path::new("."));
        let args = command
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let plan = super::super::plan(step.1).expect("獨立矩陣入口");
        assert_eq!(plan, vec![step]);
        assert!(
            super::super::plan("verify")
                .expect("完整驗證")
                .contains(&step)
        );
        for flag in [
            "--locked",
            "--workspace",
            "--feature-powerset",
            "--all-targets",
            "--partition",
            "2/3",
        ] {
            assert!(args.iter().any(|s| s == flag));
        }
        let standard = matches!(kind, Matrix::Standard);
        assert_eq!(args.iter().any(|s| s == "--depth"), !standard);
        assert_eq!(
            args.windows(2).any(|pair| pair == ["--depth", "2"]),
            !standard
        );
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--target-dir", &shard.directory()])
        );
        assert_eq!(
            args.iter().any(|s| s == "templates/standard/Cargo.toml"),
            standard
        );
    }
}

fn record(actions: [&str; 2], name: &str) -> io::Result<evidence::Report> {
    let [first, second] = actions;
    let input = format!(
        "info: {first} `cargo check --locked --target-dir out` on {name} (1/2)\ninfo: {second} `cargo check --locked --target-dir out --features default` on {name} (2/2)\n"
    );
    evidence::read(input.as_bytes(), "out", io::sink())
}

#[test]
fn each_index_must_execute_once_across_identical_plans() -> io::Result<()> {
    let first = || record(["running", "skipping"], "app");
    let second = || record(["skipping", "running"], "app");
    assert_eq!(evidence::verify(&[first()?, second()?])?, 2);
    assert!(evidence::verify(&[first()?]).is_err());
    assert!(evidence::verify(&[first()?, first()?, second()?]).is_err());
    assert!(evidence::verify(&[first()?, record(["skipping", "running"], "other")?]).is_err());
    assert!(evidence::read(&b""[..], "out", io::sink()).is_err());
    Ok(())
}

#[test]
fn partial_or_reordered_progress_is_rejected() {
    for position in ["1/2", "2/2", "1/0", "0/1", "1/1/2", "missing"] {
        let line =
            format!("info: running `cargo check --locked --target-dir out` on demo ({position})\n");
        assert!(evidence::read(line.as_bytes(), "out", io::sink()).is_err());
    }
}

proptest! {
    #[test]
    fn coverage_requires_exactly_one_owner_per_command(
        owners in proptest::collection::vec((any::<bool>(), any::<bool>()), 1..=4)
    ) {
        let action = |run| if run { "running" } else { "skipping" };
        let reports = owners.iter()
            .map(|&(a, b)| record([action(a), action(b)], "app").expect("兩筆合法進度紀錄"))
            .collect::<Vec<_>>();
        let valid = owners.iter().filter(|(a, _)| *a).count() == 1
            && owners.iter().filter(|(_, b)| *b).count() == 1;
        prop_assert_eq!(evidence::verify(&reports).is_ok(), valid);
    }
}
