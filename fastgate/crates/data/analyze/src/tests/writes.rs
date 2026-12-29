use super::{Command, outcome, run};
use crate::recurring_writes;

fn measured(id: &str, mb: u64) -> Command {
    let mut command = run(id, 1);
    command.targets[0].writes = Ok((mb * 1_000_000, "blocks".into()));
    command
}

#[test]
fn compares_only_whole_tests_of_one_project_and_outcome() {
    let mut runs = [
        measured("a", 100),
        measured("b", 400),
        measured("c", 500),
        measured("zero", 0),
        run("unknown", 1),
        measured("red", 3000),
        measured("other", 1000),
        measured("chosen", 1000),
        measured("step", 1000),
        measured("absent", 1000),
    ];
    runs[5].targets[0].status = outcome::FAILED.into();
    runs[6].project = "other".into();
    runs[7].filter = Some("one".into());
    runs[8].targets[0].kind = "lint".into();
    runs[9].targets[0].wall = std::time::Duration::ZERO;
    let rows = recurring_writes(&runs.iter().collect::<Vec<_>>());
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!((row.measured, row.unknown), (4, 1));
    assert_eq!(row.written_bytes, 1_000_000_000);
    assert_eq!(row.baseline_bytes, 100_000_000);
    assert_eq!(row.potential_bytes, 700_000_000);
}

#[test]
fn rejects_one_spike_small_totals_and_mixed_counters() {
    let a = measured("a", 100);
    let b = measured("b", 110);
    let c = measured("c", 1000);
    let mut d = measured("d", 300);
    assert!(recurring_writes(&[&a, &b, &c]).is_empty());
    assert!(recurring_writes(&[&a, &d, &measured("e", 400)]).is_empty());
    d.targets[0].writes = Ok((300_000_000, "other".into()));
    assert!(recurring_writes(&[&a, &d, &c]).is_empty());
}

fn both_outcomes() -> Vec<crate::WriteAdvice> {
    let mut runs = [100, 450, 450, 10, 900, 1000].map(|mb| measured(&mb.to_string(), mb));
    for run in &mut runs[3..] {
        run.targets[0].status = outcome::FAILED.into();
    }
    recurring_writes(&runs.iter().collect::<Vec<_>>())
}

#[test]
fn failure_and_pass_comparisons_are_ranked_by_bytes() {
    let rows = both_outcomes();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].outcome, outcome::FAILED);
    assert!(rows[0].message.contains("failure dumps"));
    assert_eq!(rows[0].pass_median_bytes, Some(450_000_000));
    let brief = rows[0].brief();
    assert!(brief.title.contains("red runs"));
    assert!(brief.action.contains("green median"));
    assert!(brief.action.contains("at most"));
    assert_eq!(rows[0].baseline_bytes, 450_000_000);
    assert_eq!(rows[0].potential_bytes, 1_000_000_000);
    assert!(rows[0].message.contains("at most"));
    assert_eq!(rows[1].outcome, outcome::PASSED);
    assert!(rows[1].message.contains("fixture copies"));
}

#[test]
fn the_larger_comparison_leads_and_both_outcomes_keep_their_advice() {
    let rows = both_outcomes();
    let entries = crate::WriteAdvice::briefs(&rows);
    assert_eq!(entries.len(), 1);
    let (_, brief) = &entries[0];
    assert_eq!(brief.amount, crate::CacheAmount::Output(1_000_000_000));
    assert!(brief.title.contains("red runs"));
    assert!(brief.action.contains("failure dumps"));
    let other = brief.other_outcome.as_deref().unwrap();
    assert!(other.contains("green runs wrote"));
    assert!(other.contains("fixture copies"));
}

#[test]
fn steady_heavy_writers_have_no_fictitious_saving() {
    let runs = [250, 250, 250, 250].map(|mb| measured("steady", mb));
    let rows = recurring_writes(&runs.iter().collect::<Vec<_>>());
    let row = &rows[0];
    assert_eq!(row.median_bytes, 250_000_000);
    assert_eq!(row.baseline_bytes, 250_000_000);
    assert_eq!(row.potential_bytes, 0);
    assert!(!row.message.contains("save"));
    let brief = row.brief();
    assert_eq!(brief.amount, crate::CacheAmount::Written(1_000_000_000));
    assert!(!brief.action.contains("save"));
    assert!(brief.action.contains("in all"));
    assert!(
        row.message
            .contains("Record traces only in a run that looks for a failure.")
    );
    let runs = [249, 249, 249, 253].map(|mb| measured("lighter", mb));
    assert!(recurring_writes(&runs.iter().collect::<Vec<_>>()).is_empty());
}

#[test]
fn failures_never_use_a_light_failure_as_the_savings_baseline() {
    let mut runs = [1, 2, 3, 1, 500, 600].map(|mb| measured("build", mb));
    for run in &mut runs[3..] {
        run.targets[0].status = outcome::FAILED.into();
    }
    let check = |runs: &[Command]| {
        let rows = recurring_writes(&runs.iter().collect::<Vec<_>>());
        assert_eq!(rows[0].potential_bytes, 0);
        assert_eq!(rows[0].pass_median_bytes, None);
        assert!(!rows[0].message.contains("save"));
    };
    check(&runs[1..]);
    for run in &mut runs[..3] {
        run.targets[0].writes = Ok((2000, "other".into()));
    }
    check(&runs);
}
