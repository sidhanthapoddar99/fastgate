//! What one green in the graph answers: parts, chosen cases and the files of a check.

use super::super::compared::{lose_the_passes, run};
use super::super::graph::stopped;
use super::super::graph_checks;
use super::super::told::{Asks, Case};
use super::super::*;
use super::{is_reused, switch};
use fastgate_workspace::config::PerFile;

/// The whole target answers its parts and its chosen cases, and none of them answers the whole.
#[test]
fn a_green_answers_what_it_covers() {
    for asks in [Asks::Package, Asks::Filter] {
        let mut whole = Case::new();
        if let Asks::Filter = asks {
            one_file_each(&mut whole);
        }
        switch(&whole, "decide");
        run(&whole, Asks::All, || whole.green());
        lose_the_passes(&whole);
        let note = run(&whole, asks, || whole.red());
        assert_eq!(note.state, VerdictState::Reused, "{note:?}");
        assert!(note.why.contains("of the whole target"), "{}", note.why);
    }
    for (asks, other) in [(Asks::Package, Asks::Filter), (Asks::Filter, Asks::Package)] {
        let case = Case::new();
        switch(&case, "decide");
        run(&case, asks, || case.green());
        lose_the_passes(&case);
        let same = run(&case, asks, || case.red());
        assert_eq!(same.state, VerdictState::Reused, "{same:?}");
        assert!(same.why.contains("alone, not of the whole"), "{}", same.why);
        for not in [other, Asks::All] {
            let note = run(&case, not, || stopped(&case));
            assert_eq!(note.state, VerdictState::Fresh);
        }
    }
}

/// Makes `t.unit` a target whose every file is a case, whose name says which cases a filter takes.
fn one_file_each(case: &mut Case) {
    let runs = &mut case.checkout.loaded.config.runs;
    runs.get_mut("t.unit").unwrap().kind = RunKind::PerFile(PerFile {
        files: vec!["read.txt".into()],
        argv: vec!["cat".into(), "{file}".into()],
        junit: false,
        parallel: false,
    });
}

/// Two cases of one name are one name in the graph, so nobody can count those that a filter takes.
#[test]
fn a_green_with_two_cases_of_one_name_answers_the_whole_alone() {
    let mut case = Case::new();
    one_file_each(&mut case);
    switch(&case, "decide");
    let twice = || {
        let mut report = case.green();
        report.cases.push(report.cases[0].clone());
        report
    };
    run(&case, Asks::All, twice);
    lose_the_passes(&case);
    assert!(is_reused(&case, "whole", || {}));
    let chosen = run(&case, Asks::Filter, || stopped(&case));
    assert_eq!(chosen.state, VerdictState::Fresh);
}

/// A check is answered with the files that it covered, which the graph names one by one.
#[test]
fn a_check_answers_with_the_files_that_it_covered() {
    let mut case = Case::new();
    switch(&case, "decide");
    let checks = graph_checks::check(&mut case);
    let green = || crate::verdict_cache::Checked {
        status: TargetStatus::Passed,
        coverage: graph_checks::covered(&["read.txt", "t/lib.rs"]),
    };
    let (note, _) = graph_checks::ran(&case, ("one", &checks), green());
    assert_eq!(note.state, VerdictState::Fresh);
    lose_the_passes(&case);
    let c = &case.checkout;
    let (dir, languages) = (c.claim("two"), Languages::new());
    let mut next = c.run(&c.home, &dir, &languages).with_checks(checks);
    next.part_of("two");
    let decided = next.decide_all(&c.asked(&c.names[..1]));
    assert_eq!(decided.reused["t.unit"].0.passed, 2);
    assert_eq!(decided.cases["t.unit"], r#"["read.txt","t/lib.rs"]"#);
}
