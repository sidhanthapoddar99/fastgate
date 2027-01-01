//! When a test whose passes never count is named, and what of its time counts.

use super::findings::days;
use super::{Command, WhyRan, outcome, reused, run, secs, target};
use crate::{Finding, Next, Rule, Sure, findings, for_improve};
use fastgate_base::no_pass;

const DOCKER: &str =
    "the check always runs, because `docker` in `scripts/db.sh` has a state that no file shows";

/// A whole run of `api` that refused every pass for this reason.
fn refused(n: i64, why: &str) -> Command {
    let mut run = run(&n.to_string(), n);
    run.targets[0].why_ran = Some(WhyRan {
        name: Some(why.into()),
        ..WhyRan::new(WhyRan::REFUSED)
    });
    run
}

fn all(many: i64, why: &str) -> Vec<Command> {
    (0..many).map(|n| refused(n, why)).collect()
}

fn improve(runs: &[Command]) -> Option<Finding> {
    let found = for_improve(&runs.iter().collect::<Vec<_>>(), &days());
    found
        .first
        .into_iter()
        .find(|f| f.rule == Rule::NeverCounts)
}

#[test]
fn five_refused_runs_give_the_reason_the_answer_and_the_time_alone_at_the_end() {
    let mut runs = all(5, DOCKER);
    for run in &mut runs {
        // `web` ends 5 s before `api`, which ran 80 s.
        run.targets.push(target("web", 15, 90));
    }
    let found = improve(&runs).expect("five refusals");
    assert_eq!((found.runs, found.time_ms), (5, 25_000));
    assert_eq!(
        (found.target.as_deref(), found.sure),
        (Some("api"), Sure::AtMost)
    );
    assert!(found.title.starts_with("FG6927  api: "), "{}", found.title);
    for said in [
        "5 whole runs since 2026-12-01",
        DOCKER,
        "`container-images: []`",
        "25s",
    ] {
        assert!(found.message.contains(said), "{said}: {}", found.message);
    }
    let next = Next::Why {
        target: "api".into(),
        run: "short-4".into(),
    };
    assert_eq!(found.next, next);
}

#[test]
fn what_the_test_waited_at_the_end_is_not_its_time() {
    let mut runs = all(5, DOCKER);
    for run in &mut runs {
        run.targets[0].waits.others = Some(secs(30));
        run.targets[0].phases.as_mut().unwrap().lock_wait = Some(secs(10));
    }
    assert_eq!(improve(&runs).expect("found").time_ms, 5 * 40_000);
}

#[test]
fn fewer_runs_a_reuse_or_a_choice_give_no_hint() {
    assert_eq!(improve(&all(4, DOCKER)), None, "four runs are few");

    let mut runs = all(6, DOCKER);
    runs[3].targets.clear();
    runs[3].reused = vec![reused("api", "0")];
    assert_eq!(improve(&runs), None, "a pass did count once");

    for why in [no_pass::ASKED_FOR, no_pass::KEPT_FOR_A_GATE] {
        assert_eq!(improve(&all(5, why)), None, "the project chose it: {why}");
    }
}

#[test]
fn a_run_with_another_reason_or_none_ends_it() {
    let others = [
        Some("commit `a.sh` before relying on its ignore rules".to_owned()),
        None,
    ];
    for other in others {
        let mut runs = all(6, DOCKER);
        runs[2].targets[0].why_ran.as_mut().unwrap().name = other.clone();
        assert_eq!(improve(&runs), None, "{other:?}");
    }
    let mut changed = all(6, DOCKER);
    changed[2].targets[0].why_ran = Some(WhyRan::new(WhyRan::CHANGED));
    assert_eq!(
        improve(&changed),
        None,
        "only a changed file kept this pass away"
    );
    // These reasons are of one pass, of the last run, of the parts, and of the whole run.
    let of_one = format!("{} was not used: its result is too old", no_pass::ONE_PASS);
    let of_last = format!("{} over the same inputs: it was stopped", no_pass::NONE);
    for why in [&*of_one, &*of_last, no_pass::PARTS, no_pass::NOT_LOOKED] {
        assert_eq!(improve(&all(5, why)), None, "{why}");
    }
}

#[test]
fn a_run_that_could_not_keep_a_whole_pass_says_nothing_of_it() {
    let silent: [fn(&mut Command); 3] = [
        |run| run.filter = Some("login".into()),
        |run| run.args = Some(vec!["--no-cache".into()]),
        |run| run.targets[0].status = outcome::INTERRUPTED.into(),
    ];
    for silence in silent {
        let mut runs = all(6, DOCKER);
        runs[2].targets[0].why_ran = None;
        silence(&mut runs[2]);
        assert_eq!(improve(&runs).expect("the other five").runs, 5);
        runs.pop();
        assert_eq!(improve(&runs), None, "only four are left");
    }
}

#[test]
fn the_config_s_answer_stands_only_with_a_reason_that_has_one() {
    let message = |why: &str| improve(&all(5, why)).expect("found").message;
    assert!(message(no_pass::MISSING_READS).contains("`reads: []`"));
    let mut both = all(5, no_pass::MISSING_READS);
    both[1] = refused(1, no_pass::KEPT_WITHOUT_READS);
    assert!(
        improve(&both).is_some(),
        "the gate says the same in other words"
    );
    for why in [
        "the check always runs, because `kubectl` in `docker/up.sh` has a state that no file shows",
        "`mise config ls` did not succeed",
    ] {
        let said = message(why);
        assert!(said.contains(&format!("{why}. Passes could")), "{said}");
    }
}

#[test]
fn one_cause_gives_one_finding_and_improve_shows_it_below_a_hundredth() {
    let mut runs = all(5, DOCKER);
    for run in &mut runs {
        run.commit = Some("c0ffee".into());
        run.saved_ms = Some(7);
    }
    let told = |runs: &[Command]| {
        let found = findings(&runs.iter().collect::<Vec<_>>(), &days(), usize::MAX).first;
        let of = |rule| found.iter().filter(|f| f.rule == rule).count();
        (of(Rule::NeverReused), of(Rule::NeverCounts))
    };
    assert_eq!(told(&runs), (0, 1));
    assert_eq!(told(&all(5, no_pass::ASKED_FOR)).1, 0);
    let mut long = run("long", 9);
    long.whole = secs(100_000);
    long.targets = vec![target("web", 15, 99_000)];
    runs.push(long);
    assert_eq!(told(&runs).1, 0, "a trifle beside the other run");
    assert!(improve(&runs).is_some());
}
