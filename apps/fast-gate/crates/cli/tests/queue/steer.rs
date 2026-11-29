//! Hold, release and cancel, and the list and `why` that show them.

use crate::common::{code, stderr, stdout};
use crate::*;
use std::time::Duration;

#[test]
fn a_full_budget_makes_the_next_run_wait_and_why_says_so() {
    let s = sample();
    let _full = fill(&s);
    let _next = wait_one(&s, "next");
    let q = settles(&s, 1, 1);
    assert_eq!(q["running"][0]["run"], "full");
    assert_eq!(q["waiting"][0]["run"], "next");
    assert_eq!(q["waiting"][0]["reason"]["kind"], "threads", "{q:#}");
    let (doc, out) = s.json(&["queue", "why", "next"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["why"][0]["state"], "waiting");
    let text = stdout(&s.run(&["queue"]));
    assert!(
        text.contains("running (1):") && text.contains("waiting (1):"),
        "{text}"
    );
}

#[test]
fn a_held_run_waits_after_room_frees_and_starts_once_released() {
    let s = sample();
    let mut full = fill(&s);
    let mut next = wait_one(&s, "next");
    settles(&s, 1, 1);
    assert_eq!(code(&s.run(&["queue", "hold", "next"])), 0);
    launched(&s, "full");
    let (doc, out) = s.json(&["queue", "cancel", "full"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["cancel"][0]["state"], "running");
    assert_eq!(doc["cancel"][0]["reached"]["kind"], "scope", "{doc:#}");
    conforms(&s, &["queue", "cancel"], &doc);
    assert_eq!(
        full.ends(Duration::from_secs(10)),
        Some(3),
        "SIGTERM ends the command; its starter cleans up and exits 3"
    );
    let q = settles(&s, 0, 1);
    assert_eq!(q["waiting"][0]["reason"]["kind"], "held", "{q:#}");
    let (doc, out) = s.json(&["queue", "release", "next"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["release"]["was_held"], true);
    assert_eq!(next.ends(Duration::from_secs(10)), Some(0));
}

#[test]
fn a_cancelled_waiter_exits_3_and_a_running_run_cannot_be_held() {
    let s = sample();
    let _full = fill(&s);
    let mut next = wait_one(&s, "next");
    settles(&s, 1, 1);
    let out = s.run(&["queue", "hold", "full"]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG8009]"),
        "{}",
        stderr(&out)
    );
    assert_eq!(code(&s.run(&["queue", "cancel", "next"])), 0);
    assert_eq!(next.ends(Duration::from_secs(10)), Some(3));
    settles(&s, 1, 0);
}

#[test]
fn a_run_id_already_in_the_queue_is_refused() {
    let s = sample();
    let _full = fill(&s);
    let out = s.run(&[
        "queue", "exec", "--edit", "--run", "full", "--memory", "8MiB", "--", "true",
    ]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG8016]"),
        "{}",
        stderr(&out)
    );
}
