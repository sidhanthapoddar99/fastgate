//! A run that could not run.

use super::stopped::{never, unknown};
use super::{FULL, SIZES, SMALL, friday, opened, says, text};
use fastgate_status::{CaseCounts, CommandParts, CommandRun, Part};

/// A target whose program is missing.
pub(crate) fn missing_program(run: &mut CommandRun) {
    run.command = "run".into();
    (run.args, run.result) = (Some(vec!["broken".into()]), "not_run".into());
    (run.edited, run.whole_ms) = (None, 40);
    run.reused.clear();
    run.targets.truncate(1);
    run.failures.truncate(1);
    run.parts = Part::Read(CommandParts {
        waited_ms: 0,
        ready_ms: 38,
        built_ms: 0,
        tested_ms: 1,
        finished_ms: 1,
    });
    (run.wait_reason, run.wait_kind) = (None, None);
    let target = &mut run.targets[0];
    (target.target, target.status) = ("broken".into(), "not_run".into());
    (target.start_ms, target.end_ms, target.wall_ms) = (Some(38), Some(39), 1);
    (target.peak_bytes, target.placement) = (None, None);
    (target.writes, target.cpu, target.phases) = (unknown(), unknown(), unknown());
    target.cases = Some(CaseCounts {
        passed: 0,
        failed: 0,
        skipped: 0,
        not_run: 0,
        overlap: None,
    });
    let failure = &mut run.failures[0];
    (failure.target, failure.status) = ("broken".into(), "not_run".into());
    (failure.case_id, failure.location) = (None, None);
    (failure.same_cause, failure.why) = (0, None);
    failure.cause =
        vec!["`no-such-tool` could not be executed; see /home/dev/logs/broken.log".into()];
}

#[test]
fn a_run_whose_program_is_missing_is_not_told_like_a_failed_test() {
    for size in SIZES {
        let log = Some(text("exit 125\n".into()));
        let screen = opened(friday(missing_program), size, log).screen(size.0, size.1);
        says(
            &screen,
            &[
                "! broken could not run",
                "`no-such-tool` could not be executed",
            ],
        );
        never(
            &screen,
            &[
                "file and line",
                "its place",
                "; see",
                "0 passed",
                "all of them",
                "✗ broken",
            ],
        );
    }
    let screen = opened(friday(missing_program), FULL, None).screen(120, 40);
    says(&screen, &["no test ran"]);
}

/// A run of two targets: `web`, whose tests all passed, and one that ended so without any case.
fn beside_a_pass(status: &'static str, cases: Option<CaseCounts>) -> impl Fn(&mut CommandRun) {
    move |run| {
        let passed = run.targets.iter().find(|t| t.target == "web").cloned();
        missing_program(run);
        (run.targets[0].status, run.targets[0].cases) = (status.into(), cases);
        run.targets.push(passed.expect("the web target"));
    }
}

#[test]
fn a_target_without_a_case_that_is_not_green_is_counted_beside_the_tests_that_passed() {
    let none = CaseCounts {
        passed: 0,
        failed: 0,
        skipped: 0,
        not_run: 0,
        overlap: None,
    };
    for cases in [None, Some(none)] {
        for (status, whole) in [
            ("not_run", "! 1 target not run"),
            ("failed", "✗ 1 target failed"),
        ] {
            let doc = friday(beside_a_pass(status, cases));
            for size in SIZES {
                let screen = opened(doc.clone(), size, None).screen(size.0, size.1);
                never(&screen, &["all of them", "1 not counted"]);
            }
            let screen = opened(doc, (190, 60), None).screen(190, 60);
            says(&screen, &["183 passed", whole]);
        }
    }
}

#[test]
fn a_run_that_could_not_run_and_kept_no_cause_has_one_sign() {
    let doc = friday(|run| {
        missing_program(run);
        run.failures.clear();
    });
    let screen = opened(doc, SMALL, None).screen(80, 24);
    says(&screen, &["! it could not run", "! not run"]);
    never(&screen, &["✗ it", "✗ broken"]);
}
