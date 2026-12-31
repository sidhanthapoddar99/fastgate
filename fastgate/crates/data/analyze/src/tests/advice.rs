//! One target and one cause are one entry, and what nobody can act on is left out and counted.

use super::{SHOP, failed, run, target};
use crate::{Advice, Aside, FEW, Finding, NoTime, Rule, Suggested, Sure, TargetCosts};
use crate::{advice, findings, left_out, to_do};
use fastgate_analytics::commands::Command;
use std::time::Duration;

const SPLIT: &str = "FG6918:test:api:";
const SLOWEST: &str = "FG6911:test:api:";

/// An open suggestion that the last analysis found and that wins so much.
fn wins(key: &str, wins: Result<u64, NoTime>) -> Suggested<'_> {
    Suggested {
        project: SHOP,
        key,
        open: true,
        marked: false,
        found: true,
        wins: Some(wins),
    }
}

/// `api` sets the end of each of three runs.
fn found() -> Vec<Finding> {
    let runs = [run("a", 0), run("b", 1), run("c", 2)];
    findings(&runs.iter().collect::<Vec<_>>(), &[], usize::MAX).first
}

fn told(findings: &[Finding], suggested: &[Suggested<'_>]) -> Vec<Advice> {
    advice(&findings.iter().collect::<Vec<_>>(), suggested)
}

#[test]
fn a_finding_and_what_answers_it_are_one_entry_with_the_largest_gain() {
    let findings = found();
    assert_eq!(findings[0].rule, Rule::SetsTheEnd);
    let suggested = [
        wins("FG6910:test:api:cart::empties", Ok(9_000)),
        wins(SPLIT, Ok(240_000)),
        wins("FG6912:test:api:cart", Ok(240_000)),
        wins("FG6911:test:web:", Ok(3_000)),
    ];
    let all = told(&findings[..1], &suggested);
    assert_eq!(all.len(), 2, "{all:?}");
    let api = &all[0];
    assert_eq!((api.finding, &api.ways[..]), (Some(0), &[2, 1, 0][..]));
    assert_eq!(api.wins, Some(Ok(240_000)), "not the sum");
    assert_eq!(api.title, "api: set the end of 3 of 3 runs");
    assert_eq!((all[1].finding, &all[1].ways[..]), (None, &[3][..]));
    assert_eq!(all[1].sure, Some(Sure::AtMost));
}

#[test]
fn a_split_only_answers_the_end_when_unfiltered_runs_take_at_least_half_its_time() {
    let mut runs = [run("a", 0), run("b", 1), run("c", 2)];
    runs[0].filter = Some("cart".into());
    runs[1].targets[0] = target("api", 15, 35);
    let ways = [wins(SPLIT, Ok(240_000)), wins(SLOWEST, Ok(3_000))];
    let end = |runs: &[Command]| {
        let set = findings(&runs.iter().collect::<Vec<_>>(), &[], usize::MAX);
        set.first
            .into_iter()
            .find(|f| f.rule == Rule::SetsTheEnd)
            .unwrap()
    };
    runs[2].targets[0] = target("api", 15, 35);
    let api = end(&runs);
    let evidence = "named files or tests accounted for 1m20s of the 2m00s";
    assert!(api.evidence.contains(evidence), "{}", api.evidence);
    assert!(api.why.contains("only help runs without a filter"));
    let all = told(&[api], &ways);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].ways, [1]);
    assert_eq!(all[0].others, [0]);
    assert_eq!(all[0].wins, Some(Ok(120_000)));
    runs[2].targets[0] = target("api", 15, 75);
    assert_eq!(told(&[end(&runs)], &ways)[0].ways, [0, 1]);
}

#[test]
fn without_a_finding_the_entry_says_its_best_way() {
    let two = [wins(SPLIT, Ok(5_000)), wins(SLOWEST, Ok(7_000))];
    let all = told(&[], &two);
    let says = "api: review its slowest cases";
    let longest = wins("FG6910:test:api:cart::empties", Ok(9_000));
    let first = told(&[], &[longest, two[0], two[1]]).remove(0);
    assert_eq!(
        first.title, "api: split the case that it waits for",
        "of any case"
    );
    // Two about different cases of one target are two entries, and each names its case.
    let varies = [
        "FG6915:test:api:cart::adds",
        "FG6915:test:api:cart::empties",
    ];
    let each = told(&[], &varies.map(|key| wins(key, Ok(9_000))));
    let says_which = |one: &Advice| one.title.contains(", cart::");
    assert!(each.len() == 2 && each.iter().all(says_which), "{each:?}");
    let odd = told(&[], &[wins("odd", Ok(9_000))]).remove(0);
    assert_eq!(odd.title, "odd", "a key of a later fastgate");
    assert_eq!((all.len(), all[0].title.as_str()), (1, says));
    assert_eq!(all[0].wins, Some(Ok(7_000)));
    // One that somebody closed is no way any more.
    let mut two = two;
    two[1].open = false;
    two[1].marked = true;
    two[1].wins = Some(Err(NoTime::Closed));
    let all = told(&[], &two);
    assert_eq!(all[0].title, "api: split it into smaller checks");
    assert!(all[0].open && all[0].ways.len() == 2, "{all:?}");
}

#[test]
fn another_cause_kind_or_project_is_another_entry() {
    let mut elsewhere = wins(SPLIT, Ok(1_000));
    elsewhere.project = "other";
    let suggested = [
        wins(SPLIT, Ok(5_000)),
        wins("FG6918:lint:api:", Ok(4_000)),
        wins("FG6921:test:api:timeout", Ok(3_000)),
        elsewhere,
    ];
    let titles: Vec<String> = told(&[], &suggested).into_iter().map(|a| a.title).collect();
    assert_eq!(
        titles,
        [
            "api: split it into smaller checks",
            "api (lint): split it into smaller checks",
            "api: lower its time limit",
            "api: split it into smaller checks",
        ]
    );
}

/// The setup and the last test are parts of the same time, so their gains are never added up.
#[test]
fn what_makes_a_target_long_is_one_entry_and_its_time_limit_another() {
    let suggested = [
        wins("FG6910:test:api:cart::empties", Ok(9_000)),
        wins("FG6920:test:api:", Ok(12_000)),
        wins("FG6922:test:api:", Ok(20_000)),
        wins("FG6921:test:api:timeout", Ok(60_000)),
        wins("FG6921:test:api:budget", Err(NoTime::Unknown)),
    ];
    let all = told(&[], &suggested);
    let rows: Vec<_> = all
        .iter()
        .map(|one| (one.title.as_str(), one.wins, one.aside))
        .collect();
    let rarely = "api: run it less often, because it was never red";
    assert_eq!(
        rows,
        [
            ("api: lower its time limit", Some(Ok(60_000)), None),
            (rarely, Some(Ok(20_000)), None),
            (
                "api: lower the time limit of its cases",
                Some(Err(NoTime::Unknown)),
                Some(Aside::NoGain)
            ),
        ]
    );
    assert_eq!(all[1].ways, [2, 1, 0]);
}

#[test]
fn one_that_a_gate_makes_is_about_the_target_of_its_name() {
    const OF_GATE: &str = "FG6913:gate:api:";
    let runs = [run("a", 0), run("b", 1)];
    let costs = TargetCosts::of(&runs.each_ref());
    let time = |key: &str| costs.can_win(key, None);
    assert_eq!(time(OF_GATE), Ok(Duration::from_secs(160)));
    assert_eq!(time(OF_GATE), time(SPLIT));
    assert_eq!(time("FG6913:gate:web:"), Err(NoTime::Unknown));
    let all = told(&[], &[wins(OF_GATE, Ok(9_000)), wins(SPLIT, Ok(9_000))]);
    assert_eq!((all.len(), all[0].kind.as_deref()), (1, Some("test")));
}

#[test]
fn what_nobody_can_act_on_is_left_out_and_counted_with_its_reason() {
    let gone = |key| Suggested {
        found: false,
        ..wins(key, Ok(8_000))
    };
    let suggested = [
        wins(SPLIT, Ok(5_000)),
        gone(SLOWEST),
        gone("FG6918:test:docs:"),
        wins("FG6915:test:web:", Err(NoTime::Unknown)),
        wins("FG6911:test:web:", Ok(0)),
        wins("FG6916:test:web:", Err(NoTime::Unknown)),
    ];
    let all = told(&[], &suggested);
    let aside: Vec<Option<Aside>> = all.iter().map(|one| one.aside).collect();
    let no_gain = Some(Aside::NoGain);
    let not_found = Some(Aside::NotFound);
    // The one with a time is first, whether the last analysis found it or not.
    assert_eq!(aside, [None, not_found, no_gain, no_gain, no_gain]);
    assert_eq!((&all[0].ways[..], &all[0].others[..]), (&[0][..], &[1][..]));
    assert_eq!(all[0].wins, Some(Ok(5_000)), "not that of the one left out");
    let says = "1 that the last gate did not find any more and 3 with no measured gain";
    assert_eq!(left_out(&all), Some((4, says.to_owned())));
    assert_eq!(left_out(&all[..1]), None);
}

#[test]
fn one_that_a_person_marked_stays_and_so_does_one_whose_runs_are_not_read_yet() {
    let mut marked = wins("FG6915:test:web:", Err(NoTime::Unknown));
    marked.marked = true;
    let mut closed = marked;
    (closed.key, closed.open) = (SPLIT, false);
    let mut unread = wins(SLOWEST, Ok(1));
    unread.wins = None;
    let all = told(&[], &[marked, closed, unread]);
    assert_eq!(left_out(&all), None, "{all:?}");
    let first = "web: find why its time varies";
    let titles: Vec<&str> = all.iter().map(|one| one.title.as_str()).collect();
    assert_eq!(titles, ["api: review its slowest cases", first]);
    assert!(all.iter().all(|one| one.open), "{all:?}");
    let alone = told(&[], &[closed]);
    assert!(!alone[0].open && alone[0].aside.is_none(), "{alone:?}");
}

#[test]
fn every_suggestion_has_words_and_none_shows_its_key() {
    for code in (6910..=6913).chain(6915..=6918) {
        for subject in ["", "cart::empties"] {
            let key = format!("FG{code}:test:api:{subject}");
            let says = to_do(&key);
            assert!(!says.contains("FG"), "{key}: {says}");
            assert!(says.ends_with(subject), "{key}: {says}");
        }
    }
}

#[test]
fn a_finding_about_a_target_names_it_first() {
    let mut runs: Vec<Command> = Vec::new();
    for at in 0..FEW as i64 {
        let mut one = failed(run(&at.to_string(), at), "x", "boom");
        one.targets.push(target("web", 15, 20));
        runs.push(one);
    }
    let runs: Vec<&Command> = runs.iter().collect();
    let all = findings(&runs, &[], usize::MAX).first;
    let cause = all.iter().find(|f| f.rule == Rule::SameCause);
    let cause = cause.unwrap_or_else(|| panic!("one cause: {all:?}"));
    assert!(cause.message.starts_with("api: red 5 times"), "{cause:?}");
    for finding in all.iter().filter(|f| f.target.is_some()) {
        let target = format!("{}: ", finding.target.as_deref().unwrap_or_default());
        assert!(finding.title.starts_with(&target), "{finding:?}");
        assert!(finding.message.starts_with(target.trim_end_matches(": ")));
    }
}
