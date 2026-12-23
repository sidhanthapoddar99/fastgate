//! What earlier passes answered, why the other targets ran, and what the chosen cases repeated.

use super::*;
use crate::{Named, Reason, Repeats, Reuse, Time, reuse};

fn answer(runs: &[Command], only: Option<&str>, top: usize) -> Reuse {
    reuse(&runs.iter().collect::<Vec<_>>(), only, top)
}

/// The run with this reason for its first target.
fn because(mut run: Command, why: &str, changed: &[&str], name: Option<&str>) -> Command {
    run.targets[0].why_ran = Some(WhyRan {
        why: why.into(),
        changed: changed.iter().map(|part| (*part).to_owned()).collect(),
        name: name.map(str::to_owned),
    });
    run
}

fn ms(time: Time) -> (Option<Duration>, u64) {
    (time.total(), time.unknown())
}

/// Each reason in words, how often it was given, and the seconds it took.
fn told(reasons: &[Reason]) -> Vec<(Option<String>, usize, u64)> {
    let told = |reason: &Reason| {
        let time = reason.ran.time.total().expect("a time").as_secs();
        (reason.said(), reason.ran.times, time)
    };
    reasons.iter().map(told).collect()
}

#[test]
fn each_reason_has_the_targets_that_gave_it_and_the_one_with_the_most_time_is_first() {
    let mut answered = run("5", 5);
    answered.targets = vec![never_started("api"), {
        let mut lint = target("lint", 0, 50);
        lint.kind = "lint".into();
        lint
    }];
    answered.reused = vec![
        reused("api", "0"),
        Reused {
            saved: None,
            ..reused("web", "0")
        },
    ];
    let mut two = because(run("4", 4), WhyRan::CHANGED, &["files", "tools"], None);
    two.targets.push(target("web", 0, 200));
    let runs = [
        because(run("1", 1), WhyRan::CHANGED, &["environment"], Some("PATH")),
        waited(
            because(run("2", 2), WhyRan::CHANGED, &["environment"], Some("LANG")),
            30,
            0,
        ),
        because(run("3", 3), WhyRan::CHANGED, &["environment"], Some("PATH")),
        two,
        answered,
    ];
    let all = answer(&runs, None, 10);
    assert_eq!((all.reused, ms(all.saved)), (2, (Some(secs(80)), 1)));
    assert_eq!((all.ran.times, all.ran.time.total()), (5, Some(secs(520))));
    let said = |text: &str| Some(text.to_owned());
    let reasons = [
        (said("changed: environment"), 3, 240),
        (None, 1, 200),
        (said("changed: files, tools"), 1, 80),
    ];
    assert_eq!(told(&all.reasons), reasons);
    let named = |name: &str, times| Named {
        name: name.into(),
        times,
    };
    assert_eq!(all.reasons[0].names, [named("PATH", 2), named("LANG", 1)]);

    let of = |all: &Reuse| -> Vec<_> {
        let of = all.targets.iter();
        of.map(|t| (t.target.clone(), t.reused, t.ran.times))
            .collect()
    };
    let (api, web) = (("api".to_owned(), 1, 4), ("web".to_owned(), 1, 1));
    assert_eq!(of(&all), [api.clone(), web.clone()], "the longest first");
    let one = answer(&runs, None, 1);
    assert_eq!((of(&one), one.targets_in_all), (vec![api], 2));
    let web_alone = answer(&runs, Some("web"), 10);
    assert_eq!((of(&web_alone), web_alone.ran.times), (vec![web], 1));
    assert_eq!(web_alone.reused, 1);
}

#[test]
fn chosen_cases_stand_apart_with_what_repeated_a_green_command() {
    let chose = |id: &str, minute, saved_ms| {
        let mut run = run(id, minute);
        run.filter = Some("login".into());
        run.commit = Some("c1".into());
        run.saved_ms = saved_ms;
        run
    };
    let mut whole = chose("w", 9, Some(7));
    whole.filter = None;
    let mut parts = chose("p", 6, Some(7));
    parts.parts = Err("the run was stopped".into());
    let runs = [
        failed(chose("1", 1, Some(7)), "login", "no"),
        chose("2", 2, Some(7)),
        chose("3", 3, Some(7)),
        failed(chose("4", 4, Some(7)), "login", "no"),
        chose("5", 5, Some(8)),
        parts,
        chose("7", 7, None),
        whole,
    ];
    let chosen = answer(&runs, None, 10).chosen;
    assert_eq!((chosen.runs, chosen.unstated), (7, 1));
    assert_eq!(ms(chosen.time), (Some(secs(540)), 1));
    // The red one counts too: the same command was green in that state before it.
    let Repeats { runs, time } = chosen.repeated;
    assert_eq!((runs, ms(time)), (3, (Some(secs(180)), 1)));
}

/// The command's own row says these two, whatever fastgate wrote it.
#[test]
fn an_older_run_that_chose_cases_or_asked_for_new_runs_says_so_itself() {
    let mut chose = run("1", 1);
    chose.filter = Some("login".into());
    let mut asked = run("2", 2);
    asked.args = Some(vec!["api".into(), "--no-cache".into()]);
    // A run that keeps to some cases and asks for a new run ran because of the second.
    let mut both = asked.clone();
    (both.id, both.filter) = ("4".into(), Some("login".into()));
    let runs = [chose, asked, run("3", 3), both];
    let whys: Vec<_> = answer(&runs, None, 10)
        .reasons
        .into_iter()
        .map(|r| r.why)
        .collect();
    let said = |why: &str| Some(why.to_owned());
    // The one of the most runs first.
    assert_eq!(whys, [said(WhyRan::NO_CACHE), None, said(WhyRan::CHOSEN)]);
}

#[test]
fn no_runs_have_no_reason() {
    let none = answer(&[], None, 10);
    assert_eq!(
        (none.reused, none.reasons.len(), none.chosen.runs),
        (0, 0, 0)
    );
}

#[test]
fn the_units_of_a_gate_count_and_a_gate_that_names_none_is_counted_apart() {
    let lint = || {
        let mut lint = target("lint", 0, 5);
        lint.kind = "lint".into();
        lint
    };
    let gate = |id: &str, minute, units: &[UnitCost]| {
        let mut gate = run(id, minute);
        gate.command = "gate".into();
        gate.targets.push(lint());
        gate.units = units.to_vec();
        gate
    };
    let answered = |name: &str, seconds| UnitCost {
        reused: true,
        ..unit(name, seconds, None)
    };
    let runs = [
        gate("1", 1, &[]),
        gate(
            "2",
            2,
            &[
                unit("api", Some(9), Some(WhyRan::CHANGED)),
                unit("web", None, None),
            ],
        ),
        gate("3", 3, &[answered("api", Some(9)), answered("web", None)]),
        run("4", 4),
    ];
    let all = answer(&runs, None, 10);
    assert_eq!((all.reused, ms(all.saved)), (2, (Some(secs(9)), 1)));
    assert_eq!((all.ran.times, all.ran.time.total()), (5, Some(secs(329))));
    assert_eq!(
        ms(all.ran.core),
        (Some(secs(640)), 1),
        "nobody measures a unit's"
    );
    assert_eq!(all.gates_unstated, 1);
    let rows: Vec<_> = (all.targets.iter())
        .map(|t| (t.kind.as_str(), t.target.as_str(), t.reused, t.ran.times))
        .collect();
    let of_two_kinds = [
        ("test", "api", 0, 4),
        ("lint", "api", 1, 1),
        ("lint", "web", 1, 0),
    ];
    assert_eq!(rows, of_two_kinds);
    let named = answer(&runs, Some("api"), 10);
    assert_eq!(
        (named.reused, named.ran.times, named.gates_unstated),
        (0, 4, 0)
    );
}
