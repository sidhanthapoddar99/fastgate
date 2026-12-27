//! What each rule counts, on runs whose lost time is known because they are made up.

use super::{SHOP, failed, older, ran_for, reused, run, secs, target, timed, unit};
use crate::{Finding, Findings, MOST, Next, NoTime, Rule, Sure, TargetCosts, findings};
use fastgate_analytics::commands::{Busy, Command, Phases, UnitCost, WhyRan};
use fastgate_analytics::insights::Most;
use fastgate_analytics::local_time::Day;
use std::time::Duration;

const DAY_MINUTES: i64 = 24 * 60;

fn days() -> Vec<Day> {
    let day = |at: i64| Day {
        name: format!("2026-12-0{}", at + 1),
        from_ms: at * DAY_MINUTES * 60_000,
        until_ms: (at + 1) * DAY_MINUTES * 60_000,
    };
    (0..9).map(day).collect()
}

fn find(runs: &[Command]) -> Findings {
    findings(&runs.iter().collect::<Vec<_>>(), &days(), MOST)
}

/// What the suggestions about a target of this kind can win.
fn at_the_end(runs: &[Command], kind: &str, target: &str) -> Option<Duration> {
    TargetCosts::of(runs.iter().collect(), &[]).at_the_end(kind, target)
}

fn got_slower(runs: &[Command], kind: &str, by_ms: i64) -> Option<Duration> {
    TargetCosts::of(runs.iter().collect(), &days()).got_slower(kind, "api", by_ms)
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

    // `web` ended 4 s after `api`, and 3 s, and its last run began before `api` ended.
    assert_eq!(at_the_end(&runs, "test", "web"), Some(secs(7)));
    assert_eq!(at_the_end(&runs, "test", "api"), Some(secs(140)));
    assert_eq!(at_the_end(&runs, "test", "docs"), None, "it did not run");
}

#[test]
fn a_run_whose_targets_do_not_all_say_when_they_ran_has_no_target_at_its_end() {
    let mut partly = run("a", 0);
    partly.targets.push(target("web", 15, 99));
    partly.targets[1].span = None;
    let runs = [partly, run("b", 1)];
    let found = of(&find(&runs), Rule::SetsTheEnd, Some("api")).expect("found");
    assert_eq!((found.runs, found.time_ms), (1, 80_000));
    assert!(found.message.contains("1 of 1 run:"), "{}", found.message);
    assert_eq!(at_the_end(&runs[..1], "test", "api"), None);
}

#[test]
fn a_time_that_some_runs_do_not_say_is_told_as_the_time_of_the_others() {
    let mut runs = [run("a", 0), run("b", 1), run("c", 2)];
    let said = |runs: &[Command]| {
        let found = of(&find(runs), Rule::SetsTheEnd, Some("api"));
        found.expect("found").evidence
    };
    assert!(said(&runs).contains("In all of them it took 1m00s to build and 3m00s to test"));
    runs[1].targets[0].phases = Err("not measured".into());
    let some = "In those that say it, all but 1, it took 40s to build and 2m00s to test";
    assert!(said(&runs).contains(some), "{}", said(&runs));
    for run in &mut runs {
        run.targets[0].phases = Err("not measured".into());
    }
    assert!(said(&runs).contains("do not say how long it built"));
}

#[test]
fn a_lint_unit_and_a_test_target_of_one_name_are_two() {
    let mut runs = [run("a", 0), run("b", 1), run("c", 2)];
    for run in &mut runs {
        let mut unit = target("api", 5, 7);
        unit.kind = "lint".into();
        run.targets.insert(0, unit);
    }
    let found = of(&find(&runs), Rule::SetsTheEnd, Some("api")).expect("found");
    assert_eq!((found.runs, found.kind.as_deref()), (3, Some("test")));
    assert_eq!(at_the_end(&runs, "test", "api"), Some(secs(240)));
    assert_eq!(at_the_end(&runs, "lint", "api"), Some(secs(0)));
    for run in &mut runs {
        run.targets.pop();
    }
    let found = of(&find(&runs), Rule::SetsTheEnd, Some("api")).expect("found");
    assert!(
        found.message.starts_with("api (lint) set"),
        "{}",
        found.message
    );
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
fn a_wait_for_threads_or_for_memory_counts_whole_and_another_wait_does_not() {
    let runs = [
        queued("narrow", 60, "threads", 60, 10),
        queued("wide", 0, "narrow", 30, 10),
        queued("line", 0, "behind-alone", 30, 10),
        queued("floor", 0, "floor", 50, 10),
    ];
    let found = find(&runs);
    let threads = of(&found, Rule::WaitedForThreads, None).expect("found");
    assert_eq!((threads.runs, threads.time_ms), (2, 90_000));
    assert_eq!(threads.next, Next::Run("short-narrow".into()));
    assert!(threads.evidence.contains("50% of the runs"));
    let memory = of(&found, Rule::WaitedForMemory, None);
    assert_eq!(counted(memory), Some((1, 50)));
}

#[test]
fn a_green_command_counts_from_its_second_time_in_the_same_state() {
    let mut other_words = saved(run("e", 5), 7);
    other_words.args = Some(vec!["web".into()]);
    let mut edited = saved(run("f", 6), 7);
    edited.edited = Some("a file changed".into());
    let mut newer = saved(run("g", 7), 7);
    newer.fastgate = "0.7.1".into();
    let asked_for = |id: &str, minute| {
        let mut run = saved(run(id, minute), 7);
        run.args = Some(vec!["api".into(), "--no-cache".into()]);
        run
    };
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
        asked_for("n", 11),
        asked_for("o", 12),
    ];
    let found = of(&find(&runs), Rule::Repeated, None);
    assert_eq!(
        counted(found.clone()),
        Some((1, 90)),
        "only `c`, past its wait"
    );
    let found = found.expect("found");
    assert_eq!(found.next, Next::Run("short-c".into()));
    let clean = |id: &str, minute, files| {
        let mut run = run(id, minute);
        (run.commit, run.uncommitted) = (Some("c0ffee".into()), files);
        run
    };
    let runs = [
        clean("p", 1, Some(0)),
        clean("q", 2, Some(1)),
        clean("r", 3, None),
        clean("s", 4, Some(0)),
    ];
    let again = of(&find(&runs), Rule::Repeated, None).expect("found");
    assert_eq!((again.runs, again.next), (1, Next::Run("short-s".into())));
    // A file that was reverted or deleted leaves no trace in these records.
    for said in [&found.message, &found.evidence, &found.why] {
        assert!(!said.contains("nothing changed"), "{said}");
    }
    assert!(found.message.contains("no newer uncommitted file"));
    assert!(found.why.contains("reverted or deleted"), "{}", found.why);
}

/// These runs again, each with another target that ended five seconds before `api`.
fn beside(runs: &[Command]) -> Vec<Command> {
    let mut runs = runs.to_vec();
    for run in &mut runs {
        run.targets.push(target("web", 15, 90));
    }
    runs
}

#[test]
fn a_test_that_never_reuses_counts_what_it_ran_alone_when_it_ran_again() {
    let mut runs: Vec<Command> = (0..5).map(|n| saved(run(&n.to_string(), n), 7)).collect();
    let count = |runs: &[Command]| counted(of(&find(runs), Rule::NeverReused, Some("api")));
    assert_eq!(count(&runs), Some((4, 320)));
    assert_eq!(count(&beside(&runs)), Some((4, 20)), "`web` ran beside it");
    assert_eq!(count(&runs[1..]), None, "four runs are few");
    let found = of(&find(&runs), Rule::NeverReused, Some("api")).expect("found");
    let next = Next::Why {
        target: "api".into(),
        run: "short-4".into(),
    };
    assert_eq!(found.next, next);
    let changed = |change: fn(&mut Command)| {
        let mut runs = runs.clone();
        runs.iter_mut().for_each(change);
        count(&runs)
    };
    let lint = changed(|run| run.targets[0].kind = "lint".into());
    assert_eq!(lint, None, "the records name no reused lint pass");
    let words = changed(|run| run.args = Some(vec!["api".into(), run.id.clone()]));
    assert_eq!(words, None, "each had other words");
    let new = changed(|run| run.args = Some(vec!["--no-cache".into()]));
    assert_eq!(new, None, "they were to reuse nothing");
    let mut answered = run("r", 9);
    answered.targets.clear();
    answered.reused = vec![reused("api", "0")];
    runs.push(answered);
    assert_eq!(count(&runs), None, "it did reuse once");
}

#[test]
fn a_target_red_and_green_in_one_state_counts_what_it_ran_alone_in_its_red_runs() {
    let red = |id: &str, minute, at| {
        let mut run = failed(saved(run(id, minute), at), "login", "no");
        run.targets[0].status = "failed".into();
        run
    };
    let mut some = red("some", 5, 7);
    some.filter = Some("login".into());
    let mut words = red("words", 6, 7);
    words.args = Some(vec!["api".into(), "--all-features".into()]);
    let runs = [
        red("a", 1, 7),
        saved(run("b", 2), 7),
        red("c", 3, 7),
        red("d", 4, 8),
        some,
        words,
    ];
    let found = of(&find(&beside(&runs)), Rule::RedAndGreen, Some("api")).expect("found");
    assert_eq!((found.runs, found.time_ms), (2, 10_000));
    let found = of(&find(&runs), Rule::RedAndGreen, Some("api")).expect("found");
    assert_eq!((found.runs, found.time_ms), (2, 160_000));
    assert!(
        found.message.contains("2 of its 2 red runs"),
        "{}",
        found.message
    );
    assert!(
        found.evidence.contains("login, 2 times"),
        "{}",
        found.evidence
    );
}

/// A pass counts more than the records say of a state, so a run that names a change was in another.
#[test]
fn a_run_that_names_a_change_repeats_nothing() {
    let ran = |id: i64, why: &str| ran_for(saved(run(&id.to_string(), id), 7), why);
    let rules = [(Rule::Repeated, None), (Rule::NeverReused, Some("api"))];
    let counts = |runs: &[Command]| {
        let found = find(runs);
        rules.map(|(rule, of_what)| counted(of(&found, rule, of_what)).map(|(runs, _)| runs))
    };
    let all = |why: &str| (0..5).map(|n| ran(n, why)).collect::<Vec<_>>();
    assert_eq!(counts(&all(WhyRan::NO_PASS)), [Some(4), Some(4)]);
    assert_eq!(counts(&all(WhyRan::CHANGED)), [None, None]);
    let mut some = all(WhyRan::CHANGED);
    some[3] = ran(3, WhyRan::REFUSED);
    some[4].targets[0].why_ran = None;
    assert_eq!(counts(&some), [Some(2), Some(2)]);

    let red = |run: Command| {
        let mut run = failed(run, "login", "no");
        run.targets[0].status = "failed".into();
        run
    };
    let both = |runs: [Command; 2]| counted(of(&find(&runs), Rule::RedAndGreen, Some("api")));
    let green = || ran(1, WhyRan::CHANGED);
    assert!(both([green(), red(ran(2, WhyRan::NO_PASS))]).is_some());
    assert_eq!(both([green(), red(ran(2, WhyRan::CHANGED))]), None);
}

#[test]
fn a_test_that_never_reuses_names_the_reasons_its_runs_gave() {
    let ran = |id: i64| saved(run(&id.to_string(), id), 7);
    let why = |runs: &[Command]| {
        let found = of(&find(runs), Rule::NeverReused, Some("api"));
        found.expect("found").why
    };
    let mut runs: Vec<Command> = (0..5).map(ran).collect();
    assert!(why(&runs).starts_with("the records do not say why it ran again. "));
    for run in &mut runs[1..4] {
        *run = ran_for(run.clone(), WhyRan::NO_PASS);
    }
    let mut refused = WhyRan::new(WhyRan::REFUSED);
    refused.name = Some("the target always runs".into());
    runs[3].targets[0].why_ran = Some(refused);
    let said = "the runs say why it ran again: no pass was there, and no change is named (2 times); \
                the target always runs (1 time)";
    assert!(
        why(&runs).starts_with(&format!("{said}; 1 of them do not. ")),
        "{}",
        why(&runs)
    );
    runs[4] = ran_for(runs[4].clone(), WhyRan::NO_PASS);
    assert!(why(&runs).contains("(3 times); the target always runs (1 time). "));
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

/// Runs of a day in which `api` built and tested so many seconds for so many cases.
fn worked(day: i64, times: &[(u64, u32)]) -> Vec<Command> {
    let ran = |(nth, (time, cases)): (i64, &(u64, u32))| {
        let minute = day * DAY_MINUTES + nth;
        let mut run = timed(&minute.to_string(), minute, *time, 2);
        run.targets[0].phases = Ok(Phases {
            build: Some(secs(5)),
            test: Some(secs(time - 5)),
            lock_wait: None,
        });
        run.targets[0].cases.as_mut().expect("known").passed = *cases;
        run
    };
    (0..).zip(times).map(ran).collect()
}

fn slower(runs: &[Command]) -> Option<Finding> {
    of(&find(runs), Rule::GotSlower, Some("api"))
}

#[test]
fn a_target_that_got_slower_and_still_is_counts_the_difference_for_each_run_since() {
    let was = worked(0, &[(40, 100); 5]);
    let mut runs = [was.clone(), worked(1, &[(60, 100); 5])].concat();
    let found = slower(&runs).expect("found");
    assert_eq!((found.runs, found.time_ms), (5, 100_000));
    for (said, what) in [
        (&found.message, "since 2026-12-02"),
        (
            &found.evidence,
            "40s for 100 cases before and 1m00s for 100 cases since",
        ),
    ] {
        assert!(said.contains(what), "{said}");
    }
    assert_eq!(found.next, Next::Trend("api".into()));
    // Another target still ran until 5 s before its end.
    for run in &mut runs {
        let (_, end) = run.targets[0].span.expect("known");
        let mut web = target("web", 0, 1);
        web.span = Some((secs(0), end - secs(5)));
        run.targets.push(web);
    }
    assert_eq!(counted(slower(&runs)), Some((5, 25)));
    let again = [
        was,
        worked(1, &[(60, 100); 10]),
        worked(2, &[(40, 100); 10]),
    ]
    .concat();
    assert_eq!(slower(&again), None, "it is fast again");
}

#[test]
fn more_cases_and_a_longer_wait_make_no_target_slower() {
    let was = worked(0, &[(40, 100); 5]);
    let with = |since: Vec<Command>| slower(&[was.clone(), since].concat());
    assert_eq!(
        with(worked(1, &[(120, 300); 5])),
        None,
        "three times the cases"
    );
    assert_eq!(
        with(worked(1, &[(38, 50); 5])),
        None,
        "half of them, and faster"
    );
    // Twice the cases, and each takes 0.2 s longer.
    assert_eq!(counted(with(worked(1, &[(120, 200); 5]))), Some((5, 200)));
    let mut waited = worked(1, &[(60, 100); 5]);
    for run in &mut waited {
        run.targets[0].phases = was[0].targets[0].phases.clone();
    }
    assert_eq!(
        with(waited.clone()),
        None,
        "it built and tested as long as before"
    );
    for run in &mut waited {
        run.targets[0].phases = Err("not measured".into());
    }
    assert_eq!(with(waited), None, "nobody knows what it did");
}

#[test]
fn a_target_whose_waits_can_explain_its_time_did_not_get_slower() {
    let was = worked(0, &[(40, 100); 5]);
    let since = |change: &dyn Fn(Command) -> Command| {
        let since = worked(1, &[(60, 100); 5]).into_iter().map(change);
        slower(&was.iter().cloned().chain(since).collect::<Vec<_>>())
    };
    assert!(since(&|run| run).is_some());
    assert_eq!(since(&older), None, "nobody recorded a wait");
}

#[test]
fn a_slowdown_counts_for_a_suggestion_of_its_kind_that_was_there_by_then() {
    let runs = [worked(0, &[(40, 100); 5]), worked(1, &[(60, 100); 5])].concat();
    let day = |at: i64| at * DAY_MINUTES * 60_000;
    assert_eq!(got_slower(&runs, "test", day(1)), Some(secs(100)));
    assert_eq!(got_slower(&runs, "test", day(1) - 1), None, "a later one");
    assert_eq!(got_slower(&runs, "lint", day(1)), None);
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

/// Its lint and typecheck take some time then too, and only its units say that nothing of them ran.
#[test]
fn a_gate_that_its_passes_answered_did_not_run_again() {
    let gate = |id: &str, minute, units: &[UnitCost]| {
        let mut gate = saved(run(id, minute), 7);
        gate.command = "gate".into();
        gate.targets[0].kind = "lint".into();
        gate.units = units.to_vec();
        gate
    };
    let answered = UnitCost {
        reused: true,
        ..unit("py", Some(9), None)
    };
    let first = gate("a", 1, &[unit("py", Some(9), Some(WhyRan::FIRST))]);
    let count =
        |second: Command| counted(of(&find(&[first.clone(), second]), Rule::Repeated, None));
    let again = unit("py", Some(9), Some(WhyRan::NO_PASS));
    let changed = unit("py", Some(9), Some(WhyRan::CHANGED));
    assert_eq!(
        count(gate("b", 2, std::slice::from_ref(&again))),
        Some((1, 90))
    );
    assert_eq!(
        count(gate("c", 3, &[answered.clone(), again])),
        Some((1, 90))
    );
    assert_eq!(count(gate("d", 4, std::slice::from_ref(&answered))), None);
    assert_eq!(count(gate("e", 5, &[changed])), None, "another state");
    let mut tested = gate("f", 6, &[answered]);
    tested.targets.push(target("api", 15, 95));
    assert_eq!(count(tested), Some((1, 90)), "its tests ran");
}

#[test]
fn a_suggestion_wins_the_end_of_its_target_or_no_more_than_was_measured_of_it() {
    let mut late = run("b", 1);
    late.targets.push(target("web", 15, 88));
    // `api` ends 80 s and 7 s after everything else.
    let runs = [run("a", 0), late];
    let costs = TargetCosts::of(runs.iter().collect(), &[]);
    let wins = |key: &str, most: Option<Duration>| costs.can_win((key, 0), 0, most.map(Most::from));
    assert_eq!(wins("FG6911:test:api:", None), Ok(secs(87)));
    let one = "FG6910:test:api:cart::empties";
    let setup = "FG6920:test:api:";
    for key in [one, setup] {
        assert_eq!(wins(key, Some(secs(10))), Ok(secs(17)));
        // Without a measured time its whole target would be a promise that neither can keep.
        assert_eq!(wins(key, None), Err(NoTime::Unknown));
    }
    // It ran, and never ended last.
    assert_eq!(wins("FG6911:test:web:", None), Ok(Duration::ZERO));
    assert_eq!(wins("FG6911:test:docs:", None), Err(NoTime::Unknown));
    // A lower limit wins only of a run that ran into the old one: `api` took 80 s and passed.
    let limit = |runs: &[Command]| {
        let costs = TargetCosts::of(runs.iter().collect(), &[]);
        let most = Most {
            of_a_run: secs(50),
            stopped_at: Some(secs(60)),
        };
        costs.can_win(("FG6921:test:api:timeout", 0), 0, Some(most))
    };
    assert_eq!(limit(&runs), Ok(Duration::ZERO));
    let mut hung = runs.clone();
    hung[0].targets[0].status = "not_run".into();
    assert_eq!(limit(&hung), Ok(secs(50)));
    hung[1].targets[0].status = "failed".into();
    hung[1].targets[0].wall = secs(59);
    assert_eq!(limit(&hung), Ok(secs(50)), "it ended before the limit");
    // A slowdown from before these runs.
    let old = costs.can_win(("FG6914:test:api:", 5), 6, None);
    assert_eq!(old, Err(NoTime::Older));
}

#[test]
fn a_small_or_overlapping_failure_still_names_the_check() {
    let mut red = failed(saved(run("r", 1), 7), "random_text", "no");
    red.targets[0].status = "failed".into();
    let mut green = saved(run("g", 2), 7);
    green.whole = secs(20_000);
    let pair = |red: Command| {
        let found = find(&[red, green.clone()]);
        of(&found, Rule::RedAndGreen, Some("api")).expect("even below one percent")
    };
    assert_eq!(pair(red.clone()).time_ms, 80_000);
    red.targets.push(target("web", 0, 100));
    let finding = pair(red);
    assert_eq!(finding.time_ms, 0);
    assert!(finding.evidence.contains("random_text"));
}

#[test]
fn only_known_clean_checkouts_share_failure_evidence() {
    let mut red = failed(run("r", 1), "race", "no");
    red.targets[0].status = "failed".into();
    let mut green = run("g", 2);
    green.worktree = "other".into();
    for run in [&mut red, &mut green] {
        run.commit = Some("c0ffee".into());
        run.uncommitted = Some(0);
        run.saved_ms = None;
    }
    let both = |red, green| of(&find(&[red, green]), Rule::RedAndGreen, Some("api"));
    assert!(both(red.clone(), green.clone()).is_some());
    let mut absent = green.clone();
    absent.targets[0].wall = Duration::ZERO;
    assert!(both(red.clone(), absent).is_none());
    red.uncommitted = Some(1);
    green.uncommitted = Some(1);
    assert!(both(saved(red, 7), saved(green, 7)).is_none());
}
