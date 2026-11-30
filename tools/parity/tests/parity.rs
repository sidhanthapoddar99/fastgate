//! Checks 1 to 3 against Studio's own selection: every tracked file, a path per case arm, and the
//! history of main. Each fails on any target Studio selects that fast-gate does not, and on any
//! extra target without an accepted explanation. Each writes its report to target/parity/<check>.md.

use fast_gate_parity::compare::{Case, case, compare, compare_with_workers};
use fast_gate_parity::studio::Studio;
use fast_gate_parity::{arms, oracle, side};
use std::fs;

#[test]
fn check_1_every_tracked_file_alone() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let cases: Vec<Case> = studio
        .tracked()
        .into_iter()
        .map(|p| case(format!("`{p}`"), vec![p]))
        .collect();
    assert!(
        cases.len() > 5000,
        "the testbed tracks {} files",
        cases.len()
    );
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    println!("Studio single-file cases: {workers} oracle workers");
    compare_with_workers("1-every-tracked-file", &studio, &compiled, &cases, workers)
        .assert_passes();
}

#[test]
fn check_2_a_path_per_crossing_arm_that_only_that_arm_decides() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let sh = fs::read_to_string(studio.root.join("scripts/common/targets.sh")).expect("targets.sh");
    let arms = arms::star_arms(&sh);
    assert!(arms.len() > 40, "found {} arms with a star", arms.len());
    let paths: Vec<String> = arms.iter().map(|a| arms::arm_path(&a.pattern)).collect();
    // Each path must get another answer from Studio once its arm is gone, or it proves nothing
    // about the port of that arm.
    let with_arm = oracle::run_cases(
        &studio.root,
        &paths.iter().map(|p| vec![p.clone()]).collect::<Vec<_>>(),
    );
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let mut unproven = Vec::new();
    for ((arm, path), before) in arms.iter().zip(&paths).zip(&with_arm) {
        let file = tmp.path().join("targets.sh");
        fs::write(&file, arms::without(&sh, arm)).expect("the changed copy");
        let after = &oracle::run_cases_with(&studio.root, Some(&file), &[vec![path.clone()]])[0];
        if after == before {
            unproven.push(arm.pattern.as_str());
        }
    }
    // An arm outside UNOBSERVABLE needs a path of its own in arms::CHOSEN_PATHS; a listed arm that
    // a path can now prove leaves the list.
    assert_eq!(
        unproven,
        arms::UNOBSERVABLE,
        "the arms whose path Studio answers alike without them"
    );
    let cases: Vec<Case> = arms
        .iter()
        .zip(paths)
        .map(|(a, path)| case(format!("`{path}` for arm `{}`", a.pattern), vec![path]))
        .collect();
    compare("2-path-per-arm", &studio, &compiled, &cases).assert_passes();
}

#[test]
fn check_2_every_literal_arm_as_a_path_of_its_own() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let sh = fs::read_to_string(studio.root.join("scripts/common/targets.sh")).expect("targets.sh");
    let paths: Vec<String> = arms::literal_arms(&sh)
        .into_iter()
        .map(|a| a.pattern)
        .collect();
    assert!(paths.len() > 100, "found {} literal arms", paths.len());
    // The one literal arm whose file is gone, which check 1 cannot reach.
    let gone = "apps/packages/contracts/editor-shortcuts.json";
    assert!(paths.iter().any(|p| p == gone), "{paths:?}");
    let cases: Vec<Case> = paths
        .into_iter()
        .map(|p| case(p.clone(), vec![p]))
        .collect();
    compare("2-literal-arms", &studio, &compiled, &cases).assert_passes();
}

#[test]
fn check_3_two_hundred_commits_of_main() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let history = studio.history("main", 200);
    assert_eq!(history.len(), 200);
    let cases: Vec<Case> = history
        .into_iter()
        .map(|(commit, paths)| {
            case(
                format!("commit {} ({} paths)", &commit[..10], paths.len()),
                paths,
            )
        })
        .collect();
    let report = compare("3-history-of-main", &studio, &compiled, &cases);
    println!(
        "fallback to every default target: oracle {} of 200, fast-gate {} of 200",
        report.fallback_oracle, report.fallback_fast_gate
    );
    report.assert_passes();
}
