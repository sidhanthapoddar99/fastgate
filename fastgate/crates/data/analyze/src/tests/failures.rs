use super::{failed, run, secs, unmeasured};
use crate::{Failures, failures};
use fastgate_analytics::commands::{Command, WhyRan};

fn told(runs: &[Command], only: Option<&str>, top: usize) -> Failures {
    failures(&runs.iter().collect::<Vec<_>>(), only, top)
}

/// `run` that took so long after its wait in line.
fn took(mut run: Command, seconds: u64) -> Command {
    run.whole = secs(seconds + 10);
    run
}

#[test]
fn each_cause_stands_once_with_every_run_that_met_it() {
    let mut second = failed(failed(run("b", 1), "logout", "boom"), "signup", "other");
    second.worktree = "/code/shop/fix".into();
    second.failures[0].same_cases = vec!["login".into(), "reset".into()];
    let mut broken = failed(run("d", 3), "", "no compiler");
    broken.exit = 3;
    broken.failures[0].cause.target = String::new();
    let mut silent = run("e", 4);
    silent.exit = 1;
    let runs = [
        failed(run("a", 0), "login", "boom"),
        second,
        run("c", 2),
        broken,
        silent,
    ];
    let found = told(&runs, None, 10);
    assert_eq!(
        (found.failed, found.not_run, found.without_cause),
        (3, 1, 1)
    );
    assert_eq!(found.time.whole(), Some(secs(360)));
    assert_eq!((found.causes_in_all, found.met_once), (3, 2));
    let boom = &found.causes[0];
    assert_eq!((boom.runs, boom.time.whole()), (2, Some(secs(180))));
    assert_eq!((boom.cases, boom.case.as_deref()), (3, Some("login")));
    assert_eq!(boom.worktrees, Some(2));
    let ends = (boom.first.run_id.as_str(), boom.last.run_id.as_str());
    assert_eq!(ends, ("a", "b"));

    let api = told(&runs, Some("api"), 10);
    assert_eq!(api.causes_in_all, 2, "the third is of no target");
}

#[test]
fn a_cause_is_listed_for_its_time_or_for_its_runs() {
    let mut runs: Vec<Command> = (0..3)
        .map(|n| failed(run(&n.to_string(), n), "login", "often"))
        .collect();
    runs.push(took(failed(run("long", 3), "login", "long"), 1_000));
    runs.push(failed(run("other", 4), "login", "neither"));
    let found = told(&runs, None, 1);
    let lines: Vec<&str> = found
        .causes
        .iter()
        .map(|met| met.cause[0].as_str())
        .collect();
    assert_eq!((lines, found.causes_in_all), (vec!["long", "often"], 3));

    let mut elsewhere = failed(unmeasured(run("x", 9)), "login", "often");
    elsewhere.project = "bakery".into();
    runs.push(elsewhere);
    let found = told(&runs, None, 10);
    assert_eq!(found.causes_in_all, 4, "one cause in two projects is two");
    assert_eq!(found.causes[3].time.total(), None);
}

#[test]
fn a_target_that_was_red_and_green_in_one_state_is_named_with_its_red_runs() {
    let state = |id: &str, minute, red: bool| {
        let mut run = run(id, minute);
        if red {
            run = failed(run, "login", "boom");
            run.targets[0].status = "failed".into();
        }
        (run.commit, run.saved_ms) = (Some("2".repeat(40)), Some(7));
        run
    };
    let mut later = state("d", 3, true);
    later.saved_ms = Some(8);
    let mut untold = state("e", 4, true);
    untold.saved_ms = None;
    let runs = [
        state("a", 0, false),
        state("b", 1, true),
        state("c", 2, true),
        later,
        untold,
    ];
    let found = told(&runs, None, 10);
    let [api] = &found.both_ways[..] else {
        panic!("{:?}", found.both_ways)
    };
    assert_eq!((api.states, api.red, api.green), (1, 2, 1));
    assert_eq!(api.time.whole(), Some(secs(160)));
    assert_eq!(
        (api.cases, api.case.as_deref(), api.case_runs),
        (1, Some("login"), 2)
    );
    assert_eq!(api.last.run_id, "c");
    assert_eq!((found.with_targets, found.without_state), (5, 1));
    assert_eq!(told(&runs, Some("web"), 10).both_ways_in_all, 0);

    // A run that found a change is in another state, and so is what comes after it.
    let mut changed = state("b", 1, true);
    changed.targets[0].why_ran = Some(WhyRan {
        why: WhyRan::CHANGED.into(),
        changed: vec!["environment".into()],
        name: None,
    });
    let runs = [state("a", 0, false), changed, state("c", 2, true)];
    assert_eq!(told(&runs, None, 10).both_ways, []);
}
