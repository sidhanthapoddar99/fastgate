use super::{Chain, Work, in_words};
use crate::doc::{
    BuildUser, CommandRun, Held, Part, RunGraph, ScriptCost, SharedBuild, TargetCost, TargetNeeds,
};
use crate::outcome;
use fastgate_base::starter::Starter;

fn unknown<T>() -> Part<T> {
    Part::Unknown {
        why: "a test".into(),
    }
}

fn script(name: &str, start_ms: u64, wall_ms: u64) -> ScriptCost {
    ScriptCost {
        kind: "test".into(),
        name: name.into(),
        status: outcome::PASSED.into(),
        start_ms: Some(start_ms),
        wall_ms,
        waited_ms: None,
    }
}

fn target(name: &str, start_ms: u64, end_ms: u64) -> TargetCost {
    TargetCost {
        kind: "test".into(),
        target: name.into(),
        status: outcome::PASSED.into(),
        start_ms: Some(start_ms),
        end_ms: Some(end_ms),
        wall_ms: end_ms - start_ms,
        cases: None,
        writes: unknown(),
        cpu: unknown(),
        phases: unknown(),
        placement: None,
        placement_reason: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        held: Held::default(),
    }
}

fn build(by: &str, (start_ms, wall_ms): (u64, u64), users: &[(&str, u64)]) -> SharedBuild {
    let user = |(target, waited_ms): &(&str, u64)| BuildUser {
        target: (*target).into(),
        waited_ms: *waited_ms,
    };
    SharedBuild {
        made_by: by.into(),
        packages: vec!["api".into(), "web".into()],
        status: outcome::PASSED.into(),
        start_ms,
        wall_ms,
        cpu_ms: None,
        users: users.iter().map(user).collect(),
    }
}

/// `gen` runs for 3 s, then `api` builds for 16 s and tests for 9 s, and `web` waits for that build
/// and tests for 4 s. The first own stage of `web` is its tests.
fn shared() -> CommandRun {
    let needs = |target: &str| TargetNeeds {
        kind: "test".into(),
        target: target.into(),
        needs: Some(vec!["gen".into()]),
        first_red_ms: None,
    };
    CommandRun {
        id: "1".into(),
        short_id: None,
        project: "p".into(),
        worktree: "/w".into(),
        worktree_gone: false,
        command: "run".into(),
        result: outcome::PASSED.into(),
        started_ms: 0,
        commit: None,
        filter: None,
        fastgate: "0".into(),
        whole_ms: 28_300,
        parts: unknown(),
        wait_reason: None,
        wait_kind: None,
        args: None,
        started_by: Starter::default(),
        edited: None,
        grant_bytes: None,
        grant_threads: None,
        allowed_threads: None,
        targets: vec![target("api", 3_100, 28_200), target("web", 19_250, 23_200)],
        reused: Vec::new(),
        failures: Vec::new(),
        graph: Some(RunGraph {
            scripts: vec![script("gen", 0, 3_000)],
            targets: vec![needs("api"), needs("web")],
            units: Vec::new(),
            folder_wait_ms: None,
            builds: Some(vec![build("api", (3_200, 16_000), &[("web", 14_000)])]),
        }),
    }
}

fn record(run: &mut CommandRun) -> &mut RunGraph {
    run.graph.as_mut().expect("its record")
}

/// What a run says after `change`.
fn said(change: impl FnOnce(&mut CommandRun)) -> String {
    let mut run = shared();
    change(&mut run);
    let chain = Chain::of(&run).expect("the run came to its end");
    in_words(&chain.links(&run), |ms| {
        format!("{}s", ms.saturating_add(500) / 1_000)
    })
}

#[test]
fn the_chain_goes_through_the_build_and_its_times_add_up_to_the_run() {
    let whole = "gen 3s, then the build of api and web 16s, then api 9s";
    assert_eq!(said(|_| ()), whole);
    // The one that waited for the build ended last: its wait is the build's time, not its own.
    let waited = said(|run| {
        run.targets[0].end_ms = Some(20_000);
    });
    assert_eq!(
        waited,
        "gen 3s, then the build of api and web 16s, then web 4s"
    );
}

#[test]
fn a_build_that_was_ready_in_time_held_nobody() {
    let ready = said(|run| {
        run.targets[1] = target("web", 25_000, 40_000);
        record(run).builds = Some(vec![build("api", (3_200, 16_000), &[("web", 3)])]);
    });
    assert_eq!(ready, "web 15s");
}

#[test]
fn a_run_without_the_record_says_what_it_said_before() {
    let old = said(|run| record(run).builds = None);
    assert_eq!(old, "gen 3s, then api 25s");
}

#[test]
fn of_two_builds_the_later_one_counts() {
    let two = said(|run| {
        let mut other = build("web", (19_300, 5_000), &[("api", 4_000)]);
        other.packages = Vec::new();
        record(run).builds.as_mut().expect("builds").push(other);
    });
    // `web` began to build long after the script had ended, so that did not let it begin.
    assert_eq!(two, "the build of all packages 5s, then api 4s");
}

#[test]
fn what_the_target_says_of_its_start_counts_before_any_guess() {
    let held = |why: &str, late: u64| {
        let why = why.to_owned();
        said(move |run| {
            record(run).builds = Some(Vec::new());
            let api = &mut run.targets[0];
            api.start_ms = api.start_ms.map(|ms| ms + late);
            api.held.queued_for = Some(why);
        })
    };
    assert_eq!(held("step", 5_000), "gen 3s, then api 25s");
    assert_eq!(held("threads", 0), "api 25s");
    assert_eq!(held("setup", 0), "gen 3s, then api 25s");
    assert_eq!(held("setup", 5_000), "api 25s");
}

/// Two commands that build in one folder take turns. The second one's start is the first one's end.
#[test]
fn a_target_that_took_its_turn_names_the_one_that_built_before() {
    let turns = |why: &str, late: u64, other: Option<u64>| {
        let why = why.to_owned();
        said(move |run| {
            record(run).builds = Some(Vec::new());
            let start = 28_200 + late;
            run.targets[1] = target("web", start, start + 6_000);
            run.targets[1].held.queued_for = Some(why);
            run.targets
                .extend(other.map(|end| target("docs", 5_000, end)));
        })
    };
    let whole = "gen 3s, then api 25s, then web 6s";
    assert_eq!(turns("builds", 40, None), whole);
    assert_eq!(turns("builds", 40, Some(9_000)), whole);
    // Another run built in that folder, two ended at that moment, or it waited for something else.
    assert_eq!(turns("builds", 5_000, None), "web 6s");
    assert_eq!(turns("builds", 40, Some(27_900)), "web 6s");
    assert_eq!(turns("threads", 40, None), "web 6s");
}

#[test]
fn the_steps_of_a_gate_lead_to_its_end_one_after_another() {
    let step = |kind: &str, (start_ms, end_ms): (u64, u64)| TargetCost {
        kind: kind.into(),
        ..target(kind, start_ms, end_ms)
    };
    let gate = |lint: (u64, u64), check: Option<(u64, u64)>| {
        said(|run| {
            for target in &mut run.targets {
                target.start_ms = target.start_ms.map(|ms| ms + 10_000);
                target.end_ms = target.end_ms.map(|ms| ms + 10_000);
            }
            let record = record(run);
            record.scripts[0].start_ms = Some(10_000);
            record.builds.as_mut().expect("builds")[0].start_ms += 10_000;
            let steps = [step("lint", lint), step("typecheck", (4_000, 9_900))];
            run.targets.splice(0..0, steps);
            run.targets.extend(check.map(|check| step("check", check)));
        })
    };
    let (lint, tests) = (
        (0, 4_000),
        "gen 3s, then the build of api and web 16s, then api 9s",
    );
    assert_eq!(
        gate(lint, Some((38_300, 40_300))),
        format!("lint 4s, then typecheck 6s, then {tests}, then check 2s")
    );
    assert_eq!(
        gate(lint, None),
        format!("lint 4s, then typecheck 6s, then {tests}")
    );
    // A moment is not worth a word, but what ended last always has one.
    assert_eq!(
        gate((3_900, 4_000), Some((38_300, 38_310))),
        format!("typecheck 6s, then {tests}, then check 0s")
    );
    // Nothing says that one waited for the other when both went on at once.
    assert_eq!(gate(lint, Some((30_000, 40_000))), "check 10s");
}

#[test]
fn a_run_that_was_stopped_and_one_without_moments_have_no_chain() {
    let mut run = shared();
    run.result = outcome::INTERRUPTED.into();
    assert_eq!(Chain::of(&run), None);
    let mut run = shared();
    record(&mut run).scripts.clear();
    run.targets.iter_mut().for_each(|t| t.end_ms = None);
    assert_eq!(Chain::of(&run), None);
}

#[test]
fn a_script_can_end_last() {
    let mut run = shared();
    record(&mut run)
        .scripts
        .push(script("late", 20_000, 20_000));
    let chain = Chain::of(&run).expect("its end");
    assert_eq!((chain.last, chain.build), (Work::Script(1), None));
}
