//! What the page must not claim: that something passes when nobody saw it, that a run was
//! counted when it was not, and that a failure is settled by a run of other tests.

use super::{FULL, SMALL, WIDE, broken, changed, line, page, run_again};
use crate::testing::{blank, fresh, story};
use fastgate_status::{CauseState, Commands};

#[test]
fn what_was_not_kept_is_said() {
    let doc = changed(|c| {
        let cause = &mut c.causes[0];
        (cause.log, cause.rerun, cause.case_count) = (None, None, 4);
        cause.cases.clear();
    });
    let screen = page(doc, FULL, "");
    line(&screen, "none was kept");
    line(&screen, "This cause kept no command.");
    line(&screen, "4 tests, without names");
    line(&page(blank(), FULL, "?"), "the store is locked");
}

#[test]
fn what_lay_in_a_deleted_worktree_is_never_said_to_pass() {
    let doc = changed(|c| {
        c.causes.truncate(1);
        c.causes[0].now = CauseState::Gone;
        c.causes[0].places[0].gone = true;
    });
    let screen = page(doc, FULL, "");
    line(&screen, "– gone");
    line(&screen, "and the worktree is gone now");
    assert!(!screen.contains("pass"), "{screen}");
}

#[test]
fn a_pass_of_some_tests_is_told_and_does_not_settle_the_failure() {
    for size in [SMALL, FULL, WIDE] {
        let screen = page(run_again(|_| ()), size, "down");
        line(&screen, "▌ ✗ failing");
        line(
            &screen,
            "Some tests passed since (14:07), but no full run has.",
        );
    }
    line(
        &page(run_again(|_| ()), WIDE, "down ?"),
        "No full run has passed in slot-2 since it failed there.",
    );
    // Not a pass there: older than the failure, in another worktree, or failed.
    let others: [fn(&mut Commands); 3] = [
        |c| c.runs[0].started_ms = c.causes[1].last_ms - 1,
        |c| c.runs[0].worktree.push('9'),
        |c| c.runs[0].targets[0].status = "failed".into(),
    ];
    for other in others {
        let screen = page(run_again(other), FULL, "down");
        assert!(!screen.contains("Some tests passed"), "{screen}");
    }
}

#[test]
fn runs_that_an_older_fastgate_kept_are_not_counted_in_silence() {
    let older = |c: &mut Commands| {
        // Counting began just now, so every listed run is older.
        c.oldest_ms = Some(c.runs[0].started_ms + 1);
        c.days.clear();
    };
    let screen = page(changed(older), FULL, "");
    line(&screen, "older not counted");
    assert!(!screen.contains("none before"), "{screen}");
    let empty = changed(|c| {
        older(c);
        c.causes.clear();
    });
    line(&page(empty, FULL, ""), "An older fastgate kept ");
}

#[test]
fn the_row_names_the_file_with_as_many_folders_as_fit() {
    let full = page(story(), FULL, "");
    let row = line(&full, "create returns 201");
    assert!(row.contains("  projects.rs:118  "), "{row}");
    // Its line gives way before its name.
    let row = line(&full, "timed out after");
    assert!(row.contains("  sidebar.spec.ts  "), "{row}");
    assert!(line(&full, "! not run").contains("cswap · gate         —"));
    // A crate's root file says nothing without its folder.
    assert!(line(&page(broken(), FULL, ""), "studio · 4").contains("  core/src/lib.rs "));
}

#[test]
fn a_commit_finds_its_causes_in_the_form_that_git_prints() {
    let whole = "90ad7f1c55e0aa21b4c3d2e1f0a9b8c7d6e5f4a3";
    let doc = changed(|c| c.causes[1].first_commit = Some(whole.into()));
    for typed in [&whole[..7], &whole[..9], whole] {
        let screen = page(doc.clone(), FULL, &format!("/ {typed} enter"));
        line(&screen, "▌ ✗ failing");
        line(&screen, "create returns 201");
    }
}

#[test]
fn an_empty_page_tells_a_clean_week_from_a_week_without_runs() {
    let clean = changed(|c| {
        c.causes.clear();
        for day in &mut c.days {
            day.passed += day.failed + day.not_run;
            (day.failed, day.not_run) = (0, 0);
        }
    });
    let screen = page(clean, FULL, "");
    line(
        &screen,
        "Nothing failed in the last 7 days. 338 runs passed.",
    );
    let screen = page(fresh(), FULL, "");
    line(
        &screen,
        "No run in the last 7 days. Start one with `fastgate run`",
    );
    assert!(!screen.contains("none"), "nothing was looked at:\n{screen}");
}

#[test]
fn a_share_of_failed_runs_is_marked_only_when_it_moved() {
    let tile = |now: u32, before: u32| {
        let doc = changed(|c| {
            for d in &mut c.days {
                (d.not_run, d.interrupted) = (0, 0);
                d.failed = if d.age > 6 { before } else { now };
                d.passed = 100 - d.failed;
            }
        });
        let screen = page(doc, FULL, "");
        screen.lines().nth(6).unwrap_or_default().to_owned()
    };
    let steady = tile(41, 42);
    assert!(steady.contains("was 42% "), "{steady}");
    assert!(!steady.contains(['▼', '▲']), "{steady}");
    assert!(tile(30, 42).contains("was 42% ▼"));
    assert!(tile(50, 42).contains("was 42% ▲"));
}

#[test]
fn a_time_before_that_fastgate_did_not_count_is_not_called_empty() {
    let began = |days_ago: i64| {
        changed(|c| {
            c.days.retain(|d| d.age < 7);
            let today = c.runs[0].started_ms;
            c.oldest_ms = Some(today - days_ago * 86_400_000);
        })
    };
    line(&page(began(9), FULL, ""), "not counted before");
    line(&page(began(9), SMALL, ""), "not counted before");
    line(&page(began(20), FULL, ""), "none before");
}
