//! A run that was stopped, and one that reused everything.

use super::{FULL, SIZES, SMALL, friday, opened, says};
use fastgate_status::{CommandParts, CommandRun, Part, Status, TargetCost};

const WHY: &str = "it was stopped before it reported what it did";

/// A run of one target, stopped after 9m 26s of which it worked 9m 13s. An older store kept the
/// work as finishing up and no target.
pub(crate) fn older(run: &mut CommandRun) {
    run.command = "run".into();
    run.args = Some(vec!["long".into()]);
    run.result = "interrupted".into();
    run.whole_ms = 566_000;
    run.parts = Part::Read(CommandParts {
        waited_ms: 9_000,
        ready_ms: 4_000,
        built_ms: 0,
        tested_ms: 0,
        finished_ms: 553_000,
    });
    (run.wait_reason, run.wait_kind, run.edited) = (None, None, None);
    run.targets.clear();
    run.reused.clear();
    run.failures.clear();
}

/// The same as the store keeps it now: its one target, and nothing else that it did.
pub(crate) fn newer(run: &mut CommandRun) {
    let mut target = run.targets[0].clone();
    older(run);
    run.parts = unknown();
    (target.target, target.status) = ("long".into(), "interrupted".into());
    target.kind = "test".into();
    (target.start_ms, target.end_ms, target.wall_ms) = (None, None, 553_000);
    (target.cases, target.log, target.peak_bytes) = (None, None, None);
    (target.writes, target.cpu, target.phases) = (unknown(), unknown(), unknown());
    (target.placement, target.placement_reason) = (None, None);
    run.targets = vec![target];
}

pub(super) fn unknown<T>() -> Part<T> {
    Part::Unknown { why: WHY.into() }
}

pub(super) fn never(screen: &str, words: &[&str]) {
    for word in words {
        assert!(!screen.contains(word), "{word:?} is wrong here\n{screen}");
    }
}

/// Words that blame the run or the log for what nobody recorded.
const WRONG: [&str; 7] = [
    "no target ran",
    "started no target",
    "kept no log",
    "finished up",
    "▒",
    "faster",
    " 0 ",
];

#[test]
fn a_stopped_run_says_how_long_it_ran_and_what_is_not_recorded() {
    for size in SIZES {
        for make in [older, newer] {
            let screen = opened(friday(make), size, None).screen(size.0, size.1);
            says(
                &screen,
                &[
                    "harbor long in",
                    "– stopped after 9m 26s",
                    "It ran 9m 13s, then was stopped",
                    "It was stopped, so its",
                    "were not recorded",
                    "It was stopped before it could say where its log is.",
                    "╌╌╌╌",
                ],
            );
            never(&screen, &WRONG);
        }
    }
}

/// One target of a stopped run: at work for this long, or one that had not started with 0.
fn cut(name: &str, wall_ms: u64) -> TargetCost {
    let mut run = friday(newer);
    let mut target = super::commands(&mut run).runs[0].targets.remove(0);
    (target.target, target.wall_ms) = (name.into(), wall_ms);
    if wall_ms == 0 {
        target.status = "not_run".into();
    }
    target
}

#[test]
fn several_targets_stopped_at_work_are_not_called_idle() {
    let doc = friday(|run| {
        newer(run);
        run.args = Some(vec!["one".into(), "two".into(), "late".into()]);
        run.whole_ms = 5_300;
        run.targets = vec![cut("one", 5_000), cut("two", 5_000), cut("late", 0)];
    });
    for size in SIZES {
        let screen = opened(doc.clone(), size, None).screen(size.0, size.1);
        says(
            &screen,
            &["It ran 5s, then was stopped", "were not recorded"],
        );
        never(&screen, &WRONG);
        never(&screen, &["0ms", "no test ran"]);
    }
    let screen = opened(doc, FULL, None).screen(120, 40);
    let result = |name: &str| {
        let inside = screen.lines().filter_map(super::inside);
        let mut rows = inside.map(|l| l.trim_start_matches([' ', '▌']));
        rows.find(|l| l.starts_with(name)).unwrap_or_default()
    };
    for name in ["one ", "two "] {
        let row = result(name);
        assert!(row.contains("╌╌") && row.contains("– stopped"), "{screen}");
    }
    let late = result("late ");
    assert!(
        late.contains("! not run") && !late.contains('╌'),
        "{screen}"
    );
}

#[test]
fn a_target_that_passed_before_the_stop_keeps_its_numbers_and_no_sum_is_whole() {
    let doc = friday(|run| {
        let passed = run.targets.iter().find(|t| t.target == "web");
        let passed = passed.expect("the web target").clone();
        newer(run);
        run.targets = vec![passed, cut("long", 553_000)];
    });
    let mut stage = opened(doc, FULL, None);
    let screen = stage.screen(120, 40);
    says(
        &screen,
        &[
            "– stopped after 9m 26s",
            "✓ 183 passed",
            "– stopped",
            "1 not counted",
            "1 not measured",
            "unknown: it was stopped before",
        ],
    );
    let memory = screen.lines().find(|l| l.contains("183 passed   "));
    let memory = memory.unwrap_or_else(|| panic!("no key numbers\n{screen}"));
    // Both sums are floors, in words or with the short sign where the key number is narrow.
    let floors = memory.matches("at least").count() + memory.matches("+ ").count();
    assert_eq!(floors, 2, "{screen}");
    assert!(
        memory.contains("at least 1.7 GB") || memory.contains("1.7 GB+"),
        "{screen}"
    );
    never(&screen, &["finished up", "all of them", "0ms"]);
    stage.press("tab");
    let row = "it was stopped, its parts are unknown";
    says(&stage.screen(160, 48), &["▌ long", "9m 13s", row]);
}

#[test]
fn a_run_stopped_in_line_says_that_nothing_ran() {
    // Stopping itself took a moment in the second one.
    for (ready_ms, finished_ms) in [(0, 0), (4, 1)] {
        let doc = friday(|run| {
            older(run);
            run.whole_ms = 9_000 + ready_ms + finished_ms;
            run.parts = Part::Read(CommandParts {
                waited_ms: 9_000,
                ready_ms,
                built_ms: 0,
                tested_ms: 0,
                finished_ms,
            });
        });
        let screen = opened(doc, FULL, None).screen(120, 40);
        says(
            &screen,
            &[
                "It was stopped before any target ran",
                "It was stopped before it had a log.",
            ],
        );
        never(&screen, &["not recorded", "╌", "It ran"]);
    }
}

/// The failed gate of Friday as one that passed, changed like this, after three like it that
/// took 2 minutes.
pub(crate) fn with_three_before(change: impl FnOnce(&mut CommandRun)) -> Status {
    let mut doc = friday(|run| {
        run.result = "passed".into();
        run.failures.clear();
        run.whole_ms = 120_000;
        (run.edited, run.reused) = (None, Vec::new());
        (run.wait_reason, run.wait_kind) = (None, None);
        if let Part::Read(parts) = &mut run.parts {
            parts.waited_ms = 0;
        }
    });
    let runs = &mut super::commands(&mut doc).runs;
    for n in 1..=3 {
        let mut earlier = runs[0].clone();
        earlier.id = format!("earlier-{n}");
        earlier.started_ms -= n * 3_600_000;
        runs.push(earlier);
    }
    change(&mut runs[0]);
    doc
}

#[test]
fn a_run_that_reused_everything_says_why_it_has_no_log() {
    let doc = friday(|run| {
        run.result = "passed".into();
        run.targets.clear();
        run.failures.clear();
    });
    let screen = opened(doc, SMALL, None).screen(80, 24);
    says(
        &screen,
        &["Every target was reused, so there is no new log."],
    );
}
