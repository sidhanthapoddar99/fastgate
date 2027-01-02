//! When the RAM cache limit is named: one that a project never uses, and one that nobody set.

use super::findings::days;
use super::{Command, run};
use crate::{CacheAmount, RamAdvice, RamBudget, ram_advice};
use fastgate_base::ram_builds as said;

const GB: u64 = 1_000_000_000;
const SUITS: Option<RamBudget> = Some(RamBudget::Unset { suits_gib: 30 });

/// A run whose Rust build went to this place for this reason and wrote so much.
fn built(n: i64, (place, reason): (&str, &str), written: u64) -> Command {
    let mut run = run(&n.to_string(), n);
    run.targets[0].placement = Some((place.into(), Some(reason.into())));
    run.targets[0].writes = Ok((written, "io.stat".into()));
    run
}

fn all(many: i64, went: (&str, &str), written: u64) -> Vec<Command> {
    (0..many).map(|n| built(n, went, written)).collect()
}

fn told(runs: &[Command], budget: Option<RamBudget>) -> Vec<RamAdvice> {
    ram_advice(&runs.iter().collect::<Vec<_>>(), &days(), budget)
}

/// As a gate says it, which waits for no lane.
fn no_ram(why: &str) -> String {
    format!(
        "a run of several kinds waits for no build lane{}{why}",
        said::NO_RAM
    )
}

#[test]
fn a_budget_that_every_build_goes_past_is_named_with_the_setting_in_the_way() {
    let folder = no_ram(said::FOLDER_OUTSIDE);
    let runs = all(5, ("disk", &folder), GB);
    let rows = told(&runs, Some(RamBudget::Set));
    let [row] = &rows[..] else { panic!("{rows:?}") };
    assert_eq!(
        (row.code, row.runs, row.written_bytes),
        ("FG6928", 5, 5 * GB)
    );
    assert_eq!(row.reason.as_deref(), Some(said::FOLDER_OUTSIDE));
    assert_eq!((&row.config, row.may_save_bytes), (&None, None));
    let brief = row.brief();
    assert_eq!(brief.amount, CacheAmount::Written(5 * GB));
    assert!(
        brief.title.contains("5 runs since 2026-12-01"),
        "{}",
        brief.title
    );
    for text in [&brief.action, &row.message] {
        let setting = "Let `target-dir`, or the setting in `.cargo/config.toml`, name";
        assert!(text.contains(setting), "{text}");
    }

    assert_eq!(
        told(&runs[1..], Some(RamBudget::Set)),
        [],
        "four runs are few"
    );
    assert_eq!(told(&runs, None), [], "the owner chose 0GiB");
    let little = all(5, ("disk", &folder), GB / 5 - 1);
    assert_eq!(told(&little, Some(RamBudget::Set)), [], "nothing to save");
    let mut once = runs.clone();
    once.push(built(5, ("ram", ""), GB));
    assert_eq!(
        told(&once, Some(RamBudget::Set)),
        [],
        "the project does use it"
    );
}

/// One run with another reason wrote more than the five with this one together.
fn finds((place, reason): (&str, &str), why: &str, setting: &str) {
    let mut runs = all(6, (place, reason), GB);
    runs[0] = built(
        0,
        ("disk", "no measured disk build for this project"),
        9 * GB,
    );
    let rows = told(&runs, Some(RamBudget::Set));
    assert_eq!(rows.len(), 1, "{reason}");
    assert_eq!((rows[0].reason.as_deref(), rows[0].runs), (Some(why), 5));
    assert!(rows[0].message.contains(setting), "{}", rows[0].message);
}

#[test]
fn the_reason_that_most_runs_gave_comes_with_the_setting_behind_it() {
    for (why, setting) in [
        (said::FOLDER_LINK, "a real folder in place of the link"),
        (said::FOLDER_FROM_SHELL, "`CARGO_TARGET_DIR`"),
        (said::WRAPPED, "`wrap: []`"),
        (said::CARGO_CHOSE, "`CARGO_BUILD_TARGET`"),
        (said::OWN_COMPILER, "`RUSTC_WRAPPER`"),
        ("the host has swap", "The runs say: the host has swap."),
    ] {
        finds(("disk", why), why, setting);
    }
}

#[test]
fn a_lane_and_the_crates_of_a_build_say_their_reason_in_other_places() {
    let lane = format!(
        "build lane 1, /cache/lane-1{}{}",
        said::NO_RAM,
        said::FIRST_BUILD
    );
    finds(
        ("lane", &lane),
        said::FIRST_BUILD,
        "deletes the build folder",
    );
    let crates = format!(
        "0 of 7{}ram.budget is full (4), no space left on the RAM disk (3)",
        said::CRATES_ON_DISK
    );
    finds(
        ("disk", &crates),
        "ram.budget is full",
        "A larger `ram.budget`",
    );
}

#[test]
fn a_run_that_cannot_tell_why_counts_for_no_reason() {
    let silent = [
        ("disk", no_ram(said::NO_BUDGET)),
        ("disk", no_ram(said::ZERO_BUDGET)),
        ("disk", said::NOT_CARGO.to_owned()),
        ("disk", String::new()),
        ("lane", "build lane 1, /cache/lane-1".to_owned()),
    ];
    for (place, reason) in &silent {
        let runs = all(6, (place, reason), GB);
        assert_eq!(told(&runs, Some(RamBudget::Set)), [], "{reason}");
    }
    let mut idle = all(5, ("disk", said::FOLDER_OUTSIDE), GB);
    for run in &mut idle {
        run.targets[0].phases.as_mut().unwrap().build = None;
    }
    assert_eq!(
        told(&idle, Some(RamBudget::Set)),
        [],
        "nothing was compiled"
    );
}

#[test]
fn much_written_without_a_budget_says_what_to_set_and_what_it_may_save() {
    let none = no_ram(said::NO_BUDGET);
    let mut runs = all(4, ("disk", &none), 2 * GB);
    runs.push(built(4, ("lane", "build lane 1, /cache/lane-1"), 2 * GB));
    let rows = told(&runs, SUITS);
    let [row] = &rows[..] else { panic!("{rows:?}") };
    assert_eq!(
        (row.code, row.runs, row.written_bytes),
        ("FG6929", 5, 10 * GB)
    );
    assert_eq!(row.config.as_deref(), Some("ram: { budget: 30GiB }"));
    assert_eq!((row.may_save_bytes, &row.reason), (Some(5 * GB), &None));
    for said in [
        "`ram: { budget: 30GiB }`",
        "`~/.fastgate/fastgate.yaml`",
        "4.7 GiB (an estimate)",
    ] {
        assert!(row.brief().action.contains(said), "{}", row.brief().action);
    }
    assert!(row.brief().title.contains("5 runs since 2026-12-01"));

    assert_eq!(
        told(&all(4, ("disk", &none), 9 * GB), SUITS),
        [],
        "four runs are few"
    );
    assert_eq!(
        told(&all(5, ("disk", &none), 2 * GB - 1), SUITS),
        [],
        "just too little"
    );
    assert_eq!(told(&runs, None), [], "turned off, or too little memory");
    assert_eq!(
        told(&runs, Some(RamBudget::Set)),
        [],
        "a budget is set since"
    );
}

#[test]
fn builds_that_a_budget_would_not_help_do_not_ask_for_one() {
    let none = no_ram(said::NO_BUDGET);
    let mut runs = all(6, ("disk", &none), 2 * GB);
    runs[2] = built(
        2,
        (
            "disk",
            &format!(
                "{}{}{}",
                said::FOLDER_OUTSIDE,
                said::NO_RAM,
                said::NO_BUDGET
            ),
        ),
        GB,
    );
    assert_eq!(
        told(&runs, SUITS),
        [],
        "its own setting keeps it out of RAM"
    );
    runs[2] = built(2, ("ram", ""), GB);
    assert_eq!(told(&runs, SUITS), [], "somebody took the budget out again");
}

#[test]
fn a_folder_of_the_projects_own_keeps_it_out_of_lanes_and_not_out_of_ram() {
    let named = format!("{}{}{}", said::NAMED_FOLDER, said::NO_RAM, said::NO_BUDGET);
    let rows = told(&all(5, ("disk", &named), 2 * GB), SUITS);
    assert_eq!(rows.len(), 1, "a budget would serve it");
}

#[test]
fn one_computer_gets_one_row_for_all_its_projects() {
    let none = no_ram(said::NO_BUDGET);
    let mut runs = all(6, ("disk", &none), 2 * GB);
    for run in &mut runs[..2] {
        run.project = "harbor".into();
    }
    let rows = told(&runs, SUITS);
    assert_eq!(rows.len(), 1);
    assert_eq!((&*rows[0].project, rows[0].runs), (super::SHOP, 6));
}
