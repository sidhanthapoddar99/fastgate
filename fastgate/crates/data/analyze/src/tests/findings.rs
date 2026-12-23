//! What each rule counts, on runs whose lost time is known because they are made up.

use super::{SHOP, all_timed, failed, reused, run, secs, target, timed};
use crate::{Finding, Findings, MOST, Next, Rule, Sure, TargetCosts, findings};
use fastgate_analytics::commands::{Busy, Command};
use fastgate_analytics::local_time::Day;

const DAY_MINUTES: i64 = 24 * 60;

fn days() -> Vec<Day> {
    let day = |at: i64| Day {
        name: format!("2026-12-0{}", at + 1),
        from_ms: at * DAY_MINUTES * 60_000,
        until_ms: (at + 1) * DAY_MINUTES * 60_000,
    };
    (0..9).map(day).collect()
}

fn find_in(runs: &[Command], machine: &[Command]) -> Findings {
    let runs: Vec<&Command> = runs.iter().collect();
    let machine: Vec<&Command> = machine.iter().collect();
    findings(&runs, &machine, &days())
}

fn find(runs: &[Command]) -> Findings {
    find_in(runs, runs)
}

/// What the rule says of the target.
fn of(found: &Findings, rule: Rule, target: Option<&str>) -> Option<Finding> {
    let is_it = |f: &&Finding| f.rule == rule && f.target.as_deref() == target;
    found.first.iter().find(is_it).cloned()
}

fn counted(finding: Option<Finding>) -> Option<(usize, u64)> {
    finding.map(|f| (f.runs, f.time_ms / 1000))
}

/// The run as it is in a checkout whose newest uncommitted file was saved at this moment.
fn saved(mut run: Command, saved_ms: i64) -> Command {
    run.commit = Some("c0ffee".into());
    run.saved_ms = Some(saved_ms);
    run
}

#[test]
fn a_target_that_sets_the_end_of_most_runs_counts_the_time_it_ran_alone() {
    let with_web = |id: &str, web: (u64, u64)| {
        let mut run = run(id, 1);
        run.targets.push(target("web", web.0, web.1));
        run
    };
    // `api` runs from 15 to 95 s: alone for 80 s, then after `web` for 60 s, then not at the end.
    let mut runs = vec![
        run("a", 0),
        with_web("b", (15, 35)),
        with_web("c", (15, 99)),
    ];
    let found = of(&find(&runs), Rule::SetsTheEnd, Some("api")).expect("two of three");
    assert_eq!((found.runs, found.time_ms), (2, 140_000));
    assert_eq!(found.sure, Sure::AtMost);
    let next = Next::Target {
        project: SHOP.into(),
        target: "api".into(),
    };
    assert_eq!(found.next, next);
    for said in ["2 of 3 runs", "2m20s"] {
        assert!(found.message.contains(said), "{}", found.message);
    }
    runs.push(with_web("d", (90, 98)));
    let half = find(&runs);
    let ends = half.first.iter().filter(|f| f.rule == Rule::SetsTheEnd);
    assert_eq!(
        ends.count(),
        0,
        "each has two of four, and half is not most"
    );

    let runs: Vec<&Command> = runs.iter().collect();
    let costs = TargetCosts::of(runs, &[]);
    // `web` ended 4 s after `api`, and 3 s, and its last run began before `api` ended.
    assert_eq!(costs.at_the_end("web"), Some(secs(7)));
    assert_eq!(costs.at_the_end("api"), Some(secs(140)));
    assert_eq!(costs.at_the_end("docs"), None, "it did not run");
}

/// A run that began at this second, waited so long for `kind`, and then ran so long on 4 threads.
fn queued(id: &str, start: i64, kind: &str, waited: u64, ran: u64) -> Command {
    let mut run = timed(id, 0, ran, 1);
    run.started_ms = start * 1000;
    run.wait_kind = Some(kind.into());
    run.whole = secs(waited + ran);
    run.parts.as_mut().expect("known").waited = secs(waited);
    run
}

#[test]
fn a_wait_counts_and_so_does_the_part_in_which_others_held_enough_unused() {
    // It holds 4 threads for 100 s and keeps 1 busy, so 3 stand unused.
    let mut holder = queued("holder", 0, "threads", 0, 100);
    holder.project = "other-4f2a9c01d7be".into();
    let mut narrow = queued("narrow", 60, "threads", 60, 10);
    narrow.grant_threads = Some(3);
    let wide = queued("wide", 0, "narrow", 30, 10);
    let line = queued("line", 0, "behind-lock", 30, 10);
    let runs = [narrow, wide, line];
    let found = find_in(&runs, &[runs.as_slice(), &[holder]].concat());
    let waited = of(&found, Rule::WaitedForThreads, None);
    assert_eq!(counted(waited.clone()), Some((2, 90)));
    assert_eq!(
        waited.expect("found").next,
        Next::Run("short-narrow".into())
    );
    // 40 s of the wait of `narrow`. `wide` took 4 threads, and no run held 4 unused.
    let unused = of(&found, Rule::ThreadsUnused, None).expect("found");
    assert_eq!((unused.runs, unused.time_ms), (1, 40_000));
    assert_eq!(
        unused.counted_before_ms, 40_000,
        "all of it is in the wait too"
    );
    assert_eq!(unused.sure, Sure::Likely);
    let next = Next::Target {
        project: "other-4f2a9c01d7be".into(),
        target: "api".into(),
    };
    assert_eq!(unused.next, next);
    assert!(unused.evidence.contains("api of other-4f2a9c01d7be"));
    assert_eq!(of(&find(&runs), Rule::ThreadsUnused, None), None);
}

#[test]
fn memory_far_above_the_peak_counts_where_another_run_waited_for_it() {
    let mut holder = queued("holder", 0, "memory", 0, 100);
    holder.grant_bytes = Some(8 << 30);
    holder.targets[0].peak_bytes = Some(2 << 30);
    let mut waiter = queued("waiter", 0, "floor", 50, 10);
    waiter.grant_bytes = Some(6 << 30);
    let count = |runs: &[Command]| counted(of(&find(runs), Rule::MemoryUnused, None));
    let mut runs = [holder, waiter];
    assert_eq!(count(&runs), Some((1, 50)));
    runs[0].targets[0].peak_bytes = Some(3 << 30);
    assert_eq!(count(&runs), None, "5 GiB are not enough");
    runs[0].targets[0].peak_bytes = None;
    assert_eq!(count(&runs), None, "an unknown peak is not zero");
}

#[test]
fn a_green_command_counts_from_its_second_time_when_nothing_changed() {
    let mut other_words = saved(run("e", 5), 7);
    other_words.args = Some(vec!["web".into()]);
    let mut edited = saved(run("f", 6), 7);
    edited.edited = Some("a file changed".into());
    let mut newer = saved(run("g", 7), 7);
    newer.fastgate = "0.7.1".into();
    let half_known = |id: &str, commit: Option<&str>, saved_ms: Option<i64>| {
        let mut run = run(id, 10);
        (run.commit, run.saved_ms) = (commit.map(str::to_owned), saved_ms);
        run
    };
    let runs = [
        half_known("j", Some("c0ffee"), None),
        half_known("k", Some("c0ffee"), None),
        half_known("l", None, Some(9)),
        half_known("m", None, Some(9)),
        saved(run("a", 1), 7),
        failed(saved(run("b", 2), 7), "login", "no"),
        saved(run("c", 3), 7),
        saved(run("d", 4), 8),
        other_words,
        edited,
        newer,
        run("h", 8),
        run("i", 9),
    ];
    let found = of(&find(&runs), Rule::Repeated, None);
    assert_eq!(
        counted(found.clone()),
        Some((1, 90)),
        "only `c`, past its wait"
    );
    assert_eq!(found.expect("found").next, Next::Run("short-c".into()));
}

#[test]
fn a_test_that_never_reuses_counts_when_it_ran_again_with_nothing_changed() {
    // The words differ, so this is no repeated command.
    let again = |n: i64| {
        let mut run = saved(run(&n.to_string(), n), 7);
        run.args = Some(vec!["api".into(), n.to_string()]);
        run
    };
    let mut runs: Vec<Command> = (0..5).map(again).collect();
    let count = |runs: &[Command]| counted(of(&find(runs), Rule::NeverReused, Some("api")));
    assert_eq!(count(&runs), Some((4, 320)));
    assert_eq!(count(&runs[1..]), None, "four runs are few");
    let found = of(&find(&runs), Rule::NeverReused, Some("api")).expect("found");
    let next = Next::Why {
        target: "api".into(),
        run: "short-4".into(),
    };
    assert_eq!(found.next, next);
    let mut lint = runs.clone();
    lint.iter_mut()
        .for_each(|run| run.targets[0].kind = "lint".into());
    assert_eq!(count(&lint), None, "the records name no reused lint pass");
    let mut answered = run("r", 9);
    answered.targets.clear();
    answered.reused = vec![reused("api", "0")];
    runs.push(answered);
    assert_eq!(count(&runs), None, "it did reuse once");
}

#[test]
fn a_target_red_and_green_in_one_state_counts_its_red_runs() {
    let red = |id: &str, minute, at| {
        let mut run = failed(saved(run(id, minute), at), "login", "no");
        run.targets[0].status = "failed".into();
        run
    };
    let mut some = red("some", 5, 7);
    some.filter = Some("login".into());
    let runs = [
        red("a", 1, 7),
        saved(run("b", 2), 7),
        red("c", 3, 7),
        red("d", 4, 8),
        some,
    ];
    let found = of(&find(&runs), Rule::RedAndGreen, Some("api")).expect("found");
    assert_eq!((found.runs, found.time_ms), (2, 180_000));
    assert!(
        found.evidence.contains("login, 2 times"),
        "{}",
        found.evidence
    );
}

#[test]
fn one_cause_counts_from_its_second_run_and_a_run_counts_for_one_cause() {
    let mut runs: Vec<Command> = (0..5)
        .map(|n| failed(run(&n.to_string(), n), "login", "no server"))
        .collect();
    let causes = |runs: &[Command]| {
        let mut found = find(runs).first;
        found.retain(|f| f.rule == Rule::SameCause);
        found
    };
    assert_eq!(causes(&runs[1..]), [], "four runs are few");
    // Every one of them met this one too, and a sixth run did.
    for run in &mut runs {
        *run = failed(run.clone(), "logout", "no session");
    }
    runs.push(failed(run("5", 5), "logout", "no session"));
    let [found] = &causes(&runs)[..] else {
        panic!("{:?}", causes(&runs))
    };
    assert_eq!((found.runs, found.time_ms), (5, 450_000));
    assert_eq!(found.evidence, "it says: no session");
    assert_eq!(found.next, Next::Run("short-5".into()));
}

#[test]
fn a_target_that_got_slower_and_still_is_counts_the_difference_for_each_run_since() {
    let day = |at: i64, times: &[u64]| all_timed(at * DAY_MINUTES, 2, times);
    let mut runs = [day(0, &[40; 5]), day(1, &[60, 60, 60, 60, 45])].concat();
    let slower = |runs: &[Command]| of(&find(runs), Rule::GotSlower, Some("api"));
    let found = slower(&runs).expect("found");
    assert_eq!((found.runs, found.time_ms), (5, 100_000));
    assert!(
        found.message.contains("since 2026-12-02"),
        "{}",
        found.message
    );
    assert_eq!(found.next, Next::Trend("api".into()));
    let costs =
        |runs: &[Command]| TargetCosts::of(runs.iter().collect(), &days()).got_slower("api");
    assert_eq!(costs(&runs), Some(secs(100)));
    runs = [day(0, &[40; 10]), day(1, &[60; 10]), day(2, &[40; 10])].concat();
    assert_eq!(slower(&runs), None, "it is fast again");
    assert_eq!(costs(&runs), None);
}

#[test]
fn the_most_hours_come_first_and_the_later_one_says_what_it_shares() {
    let runs = [saved(run("a", 1), 7), saved(run("b", 2), 7)];
    let found = find(&runs);
    let said: Vec<_> = (found.first.iter())
        .map(|f| (f.rule, f.time_ms, f.counted_before_ms))
        .collect();
    let want = [
        (Rule::SetsTheEnd, 160_000, 0),
        // 90 s of the second run, of which 80 s are in the first finding.
        (Rule::Repeated, 90_000, 80_000),
    ];
    assert_eq!(said, want);
}

#[test]
fn an_answer_has_five_findings_and_none_that_is_a_trifle() {
    let project = |n: usize| {
        let mut run = timed(&n.to_string(), 0, 100 + n as u64, 2);
        run.project = format!("shop-{n}");
        run
    };
    let mut runs: Vec<Command> = (0..7).map(project).collect();
    let mut small = project(9);
    small.targets = vec![target("api", 0, 1)];
    small.targets[0].cpu = Ok(Busy {
        cpu: secs(1),
        waiting: None,
    });
    runs.push(small);
    let found = find(&runs);
    assert_eq!(found.first.len(), MOST);
    assert_eq!(found.first[0].project, "shop-6");
    assert_eq!(found.more, 2, "one second of 14 minutes is none");
    assert_eq!(
        find(&[]),
        Findings {
            first: Vec::new(),
            more: 0
        }
    );
}
