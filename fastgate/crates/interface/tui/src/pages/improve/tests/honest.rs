//! What a saving is counted over, what the advice proves, and what an empty page says.

use super::{FASTGATE, all_stored, at, commands, reusing, rows, stored};
use crate::testing::story;
use fastgate_status::{Part, Status};

/// Two hundred runs of one test a day, as agents make them: short, and no full pass.
fn with_short_runs(mut doc: Status) -> Status {
    let days = commands(&mut doc).targets.iter_mut();
    for day in days.filter(|d| d.project == FASTGATE && d.target == "fastgate") {
        day.runs += 200;
        day.wall_ms += 200_000;
    }
    doc
}

#[test]
fn only_full_runs_are_in_the_saving_of_a_slower_target() {
    for (doc, now) in [
        (story(), "25m 24s a day"),
        // The short runs are in the measured time of now, and change no saving.
        (with_short_runs(story()), "32m 04s a day"),
    ] {
        let screen = at(&doc, "6", (120, 40));
        assert!(rows(&screen)[0].contains("~5m 16s"), "{screen}");
        assert!(screen.contains(now), "{screen}");
        assert!(screen.contains("saves ~5m 16s a day"), "{screen}");
    }
}

#[test]
fn only_full_runs_are_in_the_saving_of_a_split_test() {
    for mut doc in [story(), with_short_runs(story())] {
        // These two times are those of the whole target.
        for found in all_stored(&mut doc) {
            found.evidence.insert("program_scope".into(), 0);
        }
        let says = at(&doc, "6 down down ?", (120, 40));
        let says = says.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(says.contains("for each of its 54 full runs is"), "{says}");
    }
}

#[test]
fn the_advice_on_reuse_asks_for_days_of_real_changes() {
    let screen = at(&reusing(), "6", (120, 40));
    let screen = screen.split_whitespace().collect::<Vec<_>>().join(" ");
    for says in [
        "Run it after real changes, over some days.",
        "Two runs with no change between them always agree.",
        "Use --no-cache until it has agreed over some days of real changes.",
        "Without the line any edit runs the target again",
    ] {
        assert!(screen.contains(says), "{says}\n{screen}");
    }
    assert!(!screen.contains("twice") && !screen.contains("nothing it read"));
    let small = at(&reusing(), "6", (80, 24));
    assert!(small.contains("over some days of real changes."), "{small}");
}

/// The story with nothing to suggest: every full run takes as long as before.
pub(super) fn quiet() -> Status {
    let mut doc = story();
    for day in &mut commands(&mut doc).targets {
        day.full_ms.iter_mut().for_each(|ms| *ms = 5_000);
    }
    let projects = &mut stored(&mut doc).projects;
    projects.iter_mut().for_each(|p| p.suggestions.clear());
    if let Part::Read(analytics) = &mut doc.analytics
        && let Part::Read(builds) = &mut analytics.builds
    {
        builds.worktrees.truncate(2);
    }
    doc
}

#[test]
fn runs_without_a_result_are_not_called_no_run() {
    let mut doc = quiet();
    let c = commands(&mut doc);
    for day in &mut c.days {
        day.not_run += day.passed + day.failed;
        (day.passed, day.failed, day.interrupted) = (0, 0, 2);
        day.whole_ms.clear();
    }
    for day in &mut c.targets {
        (day.runs, day.reused, day.write_unknown) = (0, 0, 0);
    }
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("no run came to a result"), "{screen}");
    assert!(screen.contains("no target ran"), "{screen}");
    assert!(!screen.contains("no run in 7 days"), "{screen}");
    let small = at(&doc, "6", (80, 24));
    assert!(small.contains("no result yet"), "{small}");
    let says = at(&doc, "6 ?", (120, 40));
    assert!(says.contains("stopped runs and "), "{says}");
    assert!(says.contains("that could not run, because they came to no result."));
}

#[test]
fn a_command_that_never_says_when_it_builds_gets_no_build_time() {
    let told = at(&story(), "6", (120, 40));
    assert!(told.contains("On average a run builds for"), "{told}");
    let mut doc = story();
    let days = commands(&mut doc).targets.iter_mut();
    days.for_each(|d| (d.build_ms, d.test_ms) = (0, 0));
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("Find what made it 41s slower"), "{screen}");
    assert!(!screen.contains("builds for"), "{screen}");
}

#[test]
fn what_is_at_least_written_is_not_rounded_up() {
    let mut doc = story();
    let mut first = true;
    for day in &mut commands(&mut doc).targets {
        (day.write_bytes, day.write_unknown) = (0, 0);
        if std::mem::take(&mut first) {
            // 2.98 GB on each of seven days.
            (day.write_bytes, day.write_unknown) = (20_860_000_000, 1);
        }
    }
    let screen = at(&doc, "6", (120, 40));
    assert!(screen.contains("at least 2.9 GB a day"), "{screen}");
}

#[test]
fn an_empty_page_says_what_could_not_be_read() {
    let mut doc = quiet();
    let found = at(&doc, "6", (80, 24));
    assert!(found.contains("Nothing to change was found in the last 7 days."));
    let why = "the store is locked";
    doc.insights = Some(Part::Unknown { why: why.into() });
    let screen = at(&doc, "6", (80, 24));
    assert!(screen.contains("none so far"), "{screen}");
    assert!(screen.contains("Not read: each project's own analysis"));
    let screen = screen.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(screen.matches(why).count(), 1, "{screen}");
}
