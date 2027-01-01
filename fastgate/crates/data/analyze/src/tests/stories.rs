use super::{
    failed, grown, never_started, older, reused, run, secs, target, unit, unmeasured, waited,
};
use crate::{Story, held_up_in, story};
use fastgate_analytics::commands::{Command, Phases, WhyRan};

/// The story of the run with this ID among all of them.
fn of(id: &str, history: &[Command]) -> Story {
    let run = history.iter().find(|run| run.id == id).expect("a run");
    story(run, history, history)
}

#[test]
fn the_way_to_the_end_goes_through_the_targets_that_let_the_next_one_start() {
    let mut chained = run("a", 0);
    chained.targets = vec![
        target("first", 5, 30),
        target("beside", 5, 80),
        target("second", 30, 60),
        target("last", 60, 95),
        never_started("web"),
    ];
    let end = of("a", &[chained.clone()])
        .end
        .expect("its spans are known");
    let way: Vec<&str> = end.way.iter().map(|step| step.target.as_str()).collect();
    assert_eq!(way, ["first", "second", "last"]);
    let before = end.before.expect("another one ran");
    assert_eq!(
        (before.target.as_str(), before.earlier_ms),
        ("beside", 15_000)
    );

    // Nothing ended right before the last one began, so it waited for no target.
    chained.targets = vec![target("first", 5, 30), target("last", 40, 95)];
    let end = of("a", &[chained]).end.expect("its spans are known");
    assert_eq!(end.way.len(), 1);
    assert_eq!(of("a", &[unmeasured(run("a", 0))]).end, None);
    // One that does not say when it ran can be the one that ended last.
    let mut partly = run("a", 0);
    partly.targets.push(target("web", 5, 30));
    partly.targets[1].span = None;
    assert_eq!(of("a", &[partly]).end, None);
}

#[test]
fn the_way_goes_through_the_build_that_served_several_targets() {
    let mut shared = run("a", 0);
    let mut last = target("last", 26, 95);
    // It says no build, and its time began long before its first test.
    last.wall = secs(90);
    last.phases = Ok(Phases {
        build: None,
        test: Some(secs(69)),
        lock_wait: Some(secs(0)),
    });
    shared.targets = vec![target("builder", 5, 80), last.clone()];
    let told = of("a", &[shared]);
    assert_eq!(told.targets[1].build_wait_ms, Some(21_000));
    assert_eq!(told.targets[0].build_wait_ms, Some(0));
    let way = told.end.expect("its spans are known").way;
    let steps: Vec<_> = (way.iter())
        .map(|step| (step.target.as_str(), step.only_build, step.end_ms))
        .collect();
    assert_eq!(steps, [("builder", true, 25_000), ("last", false, 95_000)]);

    // A target that names no phase of its own, such as a plain command, waited for no build.
    last.phases = Ok(Phases::default());
    let mut plain = run("b", 0);
    plain.targets = vec![target("builder", 5, 80), last];
    let told = of("b", &[plain]);
    assert_eq!(told.targets[1].build_wait_ms, Some(0));
    assert_eq!(told.end.expect("its spans are known").way.len(), 1);
}

#[test]
fn the_usual_time_is_that_of_earlier_green_runs_of_the_same_command_without_their_wait() {
    let took = |id: &str, minute: i64, whole: u64| {
        let mut run = run(id, minute);
        run.whole = secs(whole);
        run
    };
    let mut other_words = took("other", 3, 900);
    other_words.args = Some(vec!["web".into()]);
    let history = [
        took("a", 0, 60),
        took("b", 1, 70),
        failed(took("red", 2, 900), "login", "boom"),
        other_words,
        unmeasured(took("unknown", 4, 900)),
        took("this", 5, 100),
        took("later", 6, 900),
    ];
    assert_eq!(of("this", &history).usual, None, "two are too few");
    let mut history = history.to_vec();
    history.insert(0, took("c", 0, 80));
    let usual = of("this", &history).usual.expect("three earlier ones");
    assert_eq!(
        (usual.runs, usual.time_ms, usual.this_ms),
        (3, 60_000, Some(90_000))
    );
    let api = &usual.targets[0];
    assert_eq!(
        (api.target.as_str(), api.usual_ms, api.this_ms),
        ("api", 80_000, 80_000)
    );
}

#[test]
fn a_cause_stands_once_with_the_earlier_runs_that_met_it() {
    let mut elsewhere = failed(run("b", 1), "login", "boom in /code/shop/slot-1/api.rs");
    elsewhere.worktree = "/code/shop/slot-1".into();
    let mut this = failed(run("this", 3), "login", "boom in /code/shop/main/api.rs");
    this = failed(this, "logout", "boom in /code/shop/main/api.rs");
    this = failed(this, "sign up", "another one");
    let history = [
        failed(run("a", 0), "login", "boom in /code/shop/main/api.rs"),
        elsewhere,
        failed(run("c", 2), "login", "quite another one"),
        this,
        failed(run("later", 4), "login", "boom in /code/shop/main/api.rs"),
    ];
    let failures = of("this", &history).failures;
    let told: Vec<_> = (failures.iter())
        .map(|f| (f.case.as_deref(), f.cases, f.earlier_runs))
        .collect();
    assert_eq!(
        told,
        [(Some("login"), 2, Some(2)), (Some("sign up"), 1, Some(0))]
    );
    let ids = |row: &Option<crate::RunRow>| row.as_ref().map(|run| run.run_id.clone());
    assert_eq!(ids(&failures[0].first).as_deref(), Some("a"));
    assert_eq!(ids(&failures[0].last).as_deref(), Some("b"));
    assert_eq!(failures[1].first, None);
}

#[test]
fn failures_whose_cause_is_not_known_are_not_one_and_nobody_met_them_before() {
    let unknown = |id: &str, minute| {
        let mut run = failed(failed(run(id, minute), "login", ""), "logout", "");
        for failure in &mut run.failures {
            failure.cause.location = None;
        }
        run
    };
    let failures = of("this", &[unknown("a", 0), unknown("this", 1)]).failures;
    let told: Vec<_> = (failures.iter())
        .map(|f| (f.case.as_deref(), f.earlier_runs))
        .collect();
    assert_eq!(told, [(Some("login"), None), (Some("logout"), None)]);
}

#[test]
fn what_came_next_is_the_same_command_in_the_same_worktree() {
    let mut elsewhere = run("elsewhere", 1);
    elsewhere.worktree = "/code/shop/slot-1".into();
    let mut other_words = run("other", 2);
    other_words.args = Some(vec!["web".into()]);
    let history = [
        failed(run("this", 0), "login", "boom"),
        elsewhere,
        other_words,
        failed(run("next", 3), "login", "boom"),
        failed(run("third", 4), "login", "boom"),
        run("green", 5),
        run("greener", 6),
    ];
    let later = of("this", &history).later.expect("its worktree is known");
    assert_eq!(later.next.expect("it ran again").run_id, "next");
    assert_eq!(later.green.expect("it got green").run_id, "green");

    let next_is_green = of("green", &history).later.expect("its worktree is known");
    assert_eq!(next_is_green.next.expect("it ran again").run_id, "greener");
    assert_eq!(next_is_green.green, None, "said once");

    let mut hidden = history.to_vec();
    hidden.iter_mut().for_each(|run| run.worktree.clear());
    assert_eq!(of("this", &hidden).later, None, "nobody knows where it ran");
}

#[test]
fn a_reused_pass_names_the_run_that_earned_it_by_the_id_that_is_still_kept() {
    let mut this = run("this", 1);
    this.targets.clear();
    this.reused = vec![reused("api", "a"), reused("web", "gone")];
    let told = of("this", &[run("a", 0), this]);
    let passes: Vec<_> = (told.reused.iter())
        .map(|pass| (pass.origin.as_str(), pass.origin_short_id.as_deref()))
        .collect();
    assert_eq!(passes, [("a", Some("short-a")), ("gone", None)]);
    assert_eq!(told.end, None);
}

#[test]
fn a_number_that_nobody_measured_is_unknown_in_a_targets_row_and_in_the_grant() {
    let told = of("a", &[unmeasured(run("a", 0))]);
    let api = &told.targets[0];
    assert_eq!(
        (api.built_ms, api.tested_ms, api.core_ms),
        (None, None, None)
    );
    assert_eq!((api.start_ms, api.threads_used), (None, None));
    let grant = &told.grant;
    assert_eq!((grant.threads, grant.threads_used), (None, None));
    assert_eq!(grant.threads_allowed, None);

    let mut measured = run("a", 0);
    measured.targets.push(never_started("web"));
    let told = of("a", &[measured]);
    assert_eq!(told.targets[1].core_ms, Some(0));
    assert_eq!(told.targets[1].threads_used, None, "of no time");
    let used = told.grant.threads_used.expect("known");
    assert!((used - 160.0 / 90.0).abs() < 1e-9, "{used}");
}

/// 4 for 30 s and 12 for 60 s. One that an older fastgate kept says only on how many it started.
#[test]
fn the_grant_says_how_many_threads_the_run_was_allowed_on_average() {
    let threads = |run: Command| {
        let grant = of("a", &[run]).grant;
        (grant.threads, grant.threads_allowed)
    };
    assert_eq!(threads(run("a", 0)), (Some(4), Some(4.0)));
    assert_eq!(threads(grown("a", 0)), (Some(4), Some(840.0 / 90.0)));
    let older = Command {
        widths: None,
        ..run("a", 0)
    };
    assert_eq!(threads(older), (Some(4), None));
}

#[test]
fn a_target_says_what_it_waited_and_an_older_run_only_what_its_phases_tell() {
    let mut with_web = waited(run("a", 0), 7);
    with_web.targets[0].phases.as_mut().unwrap().lock_wait = Some(secs(2));
    with_web.targets.push(never_started("web"));
    let waits = |run: &Command| {
        let told = of("a", std::slice::from_ref(run)).targets.into_iter();
        let waits = told.map(|t| (t.waited_ms, t.others_wait_ms));
        waits.collect::<Vec<_>>()
    };
    let web = (Some(0), Some(0));
    assert_eq!(waits(&with_web), [(Some(9_000), Some(7_000)), web]);
    assert_eq!(waits(&older(with_web))[0], (Some(2_000), None));
}

/// The run with this wait in line at its start.
fn in_line(mut run: Command, waited: u64) -> Command {
    let mut parts = run.parts.clone().expect("its parts");
    parts.waited = secs(waited);
    run.parts = Ok(parts);
    run
}

#[test]
fn a_run_waited_behind_those_that_had_threads_meanwhile() {
    let other = |id: &str, start_s: i64, waited: u64, threads: u32| {
        let mut run = in_line(run(id, 0), waited);
        run.started_ms = 600_000 + start_s * 1_000;
        run.grant_threads = Some(threads);
        run
    };
    // It waits from 0 to 50 s. Each other one has its threads until 100 s after it started.
    let waited = other("me", 0, 50, 4);
    let mut unmeasured = unmeasured(other("unknown", -40, 0, 8));
    unmeasured.grant_threads = Some(8);
    let mut elsewhere = other("long", -60, 5, 4);
    elsewhere.project = "other-1".into();
    elsewhere.grant_bytes = Some(9);
    let beside = [
        elsewhere,
        other("wide", -80, 5, 9),
        other("before", -100, 0, 32),
        other("late", 0, 49, 2),
        other("behind it too", 1, 60, 16),
        other("small", -51, 5, 1),
        unmeasured,
        waited.clone(),
    ];
    let told = |run: &Command| {
        let behind = story(run, &[], &beside).behind?;
        let holders = behind.runs.into_iter();
        let holders = holders.map(|h| (h.run.run_id, h.threads, h.together_ms));
        Some((holders.collect::<Vec<_>>(), behind.in_all))
    };
    let named = |id: &str, threads, ms| (id.to_owned(), threads, ms);
    let holders = vec![
        named("wide", 9, 20_000),
        named("long", 4, 40_000),
        named("small", 1, 49_000),
    ];
    assert_eq!(told(&waited), Some((holders, 4)));
    let first = story(&waited, &[], &beside).behind.expect("it waited");
    assert_eq!(first.runs[1].memory_bytes, Some(9));
    assert_eq!(first.runs[1].run.project, "other-1");
    assert_eq!(
        held_up_in(&waited),
        Some((600_000 - 24 * 3_600_000, 650_000))
    );

    let alone = story(&waited, &[], &[]).behind.expect("it waited");
    assert_eq!((alone.runs.len(), alone.in_all), (0, 0));
    assert_eq!(told(&in_line(waited.clone(), 0)), None, "it did not wait");
    assert_eq!(told(&super::unmeasured(waited)), None, "nobody knows");
}

#[test]
fn a_gate_tells_which_units_a_pass_answered_and_why_the_others_ran() {
    let mut gate = run("g", 0);
    gate.uncommitted = Some(0);
    gate.units = vec![unit("py", Some(9), None), {
        let mut reused = unit("web", Some(4), None);
        reused.reused = true;
        reused
    }];
    let told = |gate: &Command| of("g", std::slice::from_ref(gate));
    let story = told(&gate);
    assert_eq!(story.about.uncommitted, Some(0));
    let units: Vec<_> = (story.units.iter())
        .map(|u| (u.unit.as_str(), u.reused, u.time_ms, u.why_ran.is_some()))
        .collect();
    let known = [
        ("py", false, Some(9_000), false),
        ("web", true, Some(4_000), false),
    ];
    assert_eq!(units, known);
    gate.args = Some(vec!["--no-cache".into()]);
    let why = |at: usize| told(&gate).units[at].why_ran.clone();
    assert_eq!(why(0), Some(WhyRan::new(WhyRan::NO_CACHE)));
    assert_eq!(why(1), None, "a pass answered it");
}
