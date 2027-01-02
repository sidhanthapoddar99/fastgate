use super::{Command, WhyRan, run, unit};
use crate::{CacheAmount, MissAdvice, recurring_misses};
use std::time::Duration;

fn changed(n: i64, input: &str) -> Command {
    let mut c = run(&n.to_string(), n);
    let mut why = WhyRan::new(WhyRan::CHANGED);
    why.changed.push(input.into());
    why.name = (input == "environment").then(|| "PATH".into());
    c.targets[0].why_ran = Some(why);
    c
}

#[test]
fn requires_the_same_sole_reason_in_measured_whole_passes() {
    for input in ["tools", "toolchain", "settings", "environment"] {
        let first = changed(1, input);
        let mut second = changed(2, input);
        assert!(recurring_misses(&[&first]).is_empty());
        let rows = recurring_misses(&[&first, &second]);
        assert_eq!(rows[0].misses, 2);
        assert_eq!(rows[0].check_ms, 160_000);
        assert_eq!(rows[0].first_name.is_some(), input == "environment");
        second.filter = Some("one".into());
        assert!(recurring_misses(&[&first, &second]).is_empty());
        second.filter = None;
        second.targets[0]
            .why_ran
            .as_mut()
            .unwrap()
            .changed
            .push("files".into());
        assert!(recurring_misses(&[&first, &second]).is_empty());
    }
}

#[test]
fn gate_units_have_their_own_time_and_reuse_is_excluded() {
    let mut runs = [changed(1, "toolchain"), changed(2, "toolchain")];
    for c in &mut runs {
        let mut lint = unit("api", Some(3), None);
        lint.why_ran = c.targets.remove(0).why_ran;
        c.units.push(lint);
    }
    assert_eq!(recurring_misses(&[&runs[0], &runs[1]])[0].check_ms, 6000);
    runs[1].units[0].reused = true;
    assert!(recurring_misses(&[&runs[0], &runs[1]]).is_empty());
}

fn shared_path_changes() -> Vec<Command> {
    let mut runs: Vec<_> = (1..=4).map(|n| changed(n, "environment")).collect();
    for (index, run) in runs.iter_mut().enumerate() {
        let why = run.targets.remove(0).why_ran;
        let checks = if index == 3 { 9 } else { 16 };
        for i in 0..checks {
            let seconds = [50, 100, 75, 3].get(i).copied().unwrap_or(2);
            let mut check = unit(&format!("check-{i}"), Some(seconds), None);
            check.why_ran = why.clone();
            run.units.push(check);
        }
    }
    runs
}

#[test]
fn one_variable_names_only_the_three_costliest_checks() {
    let runs = shared_path_changes();
    let rows = recurring_misses(&runs.iter().collect::<Vec<_>>());
    assert_eq!(rows.len(), 16);
    for row in &rows {
        assert_eq!(row.group_checks, 16);
        assert_eq!(row.group_misses, 57);
        assert_eq!(row.group_check_ms, 994_000);
    }
    let entries = MissAdvice::briefs(&rows);
    assert_eq!(entries.len(), 1);
    let (row, brief) = &entries[0];
    assert_eq!(brief.amount, CacheAmount::Check(994_000));
    assert_eq!(
        brief.title,
        "FG6925  PATH changed: 16 checks missed their pass 57 times"
    );
    assert!(brief.action.contains("At most 16m34s of check time"));
    assert!(
        brief
            .action
            .contains("check-1, check-2, check-0 and 13 more")
    );
    assert!(!brief.action.contains("check-3"));
    assert_eq!(row.group_next().last().unwrap(), &row.project);
    assert_eq!(row.next.last().unwrap(), "check-1");
}

#[test]
fn the_threshold_is_per_project_input_and_variable_across_check_kinds() {
    let mut runs: Vec<_> = (1..=8).map(|n| changed(n, "environment")).collect();
    for (i, run) in runs.iter_mut().enumerate() {
        let target = &mut run.targets[0];
        target.wall = Duration::from_millis(8_000);
        let why = target.why_ran.as_mut().unwrap();
        match i / 2 {
            0 => {
                let mut check = unit("lint-api", Some(7), None);
                check.why_ran = Some(why.clone());
                run.units.push(check);
            }
            1 => run.project = "other".into(),
            2 => why.name = Some("HOME".into()),
            _ => why.changed = vec!["tools".into()],
        }
    }
    let rows = recurring_misses(&runs.iter().collect::<Vec<_>>());
    assert_eq!(rows.len(), 5);
    let entries = MissAdvice::briefs(&rows);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0.group_checks, 2);
    assert_eq!(entries[0].0.group_check_ms, 30_000);
    runs[0].targets[0].wall -= Duration::from_millis(1);
    let rows = recurring_misses(&runs.iter().collect::<Vec<_>>());
    assert_eq!(rows.len(), 5);
    assert!(MissAdvice::briefs(&rows).is_empty());
}

#[test]
fn a_recurring_path_folder_names_the_checks_the_time_and_the_setting() {
    let mut runs = shared_path_changes();
    for unit in runs.iter_mut().flat_map(|run| &mut run.units) {
        unit.why_ran.as_mut().unwrap().name = Some("PATH folder /extra/bin".into());
    }
    let rows = recurring_misses(&runs.iter().collect::<Vec<_>>());
    let entries = MissAdvice::briefs(&rows);
    let (_, brief) = &entries[0];
    assert!(brief.title.contains("16 checks missed their pass 57 times"));
    assert!(brief.action.contains("16m34s"));
    assert!(
        brief.action.contains("checks.path.remove"),
        "{}",
        brief.action
    );
    assert!(brief.action.contains("/extra/bin"));
}
