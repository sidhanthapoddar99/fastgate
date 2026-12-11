//! A Rust target's pass is proved by its own judged cases: every case passed or skipped with no
//! retry, the target passed, and nothing of it was itself reused.

use super::proof::judged_pass;
use crate::session::{ReusedPass, TargetReport};
use crate::{CaseId, CaseResult, CaseStatus, Reported, TargetStatus};
use std::time::Duration;

fn case(name: &str) -> crate::verdict::Judged {
    let mut result = CaseResult::new(CaseId(name.into()), Reported::Passed, None);
    result.retries = Some(0);
    crate::verdict::Judged {
        case_key: None,
        result,
        status: CaseStatus::Passed,
        why: None,
    }
}

fn passed(cases: Vec<crate::verdict::Judged>) -> TargetReport {
    TargetReport {
        name: "rust".into(),
        status: TargetStatus::Passed,
        cases,
        reused: None,
        skipped: 1,
        diagnostics: Vec::new(),
        filter_missed: false,
        tool: None,
        filterable: true,
        wall: Duration::ZERO,
        peak_bytes: None,
        build_placement: crate::placement::Placement::Disk("fixture".into()),
        writes: Err("fixture"),
        peak_scope: "none",
        memory_note: None,
        busy: None,
        log: "rust.log".into(),
        parts: Vec::new(),
    }
}

#[test]
fn a_complete_zero_retry_pass_is_proved_with_its_cases() {
    let (counts, names) = judged_pass(&passed(vec![case("a one"), case("a two")])).unwrap();
    assert_eq!(counts.passed.get(), 2);
    assert_eq!(counts.skipped, 1);
    assert_eq!(names, ["Passed:a one", "Passed:a two"]);
}

#[test]
fn a_pass_with_a_retry_is_never_proved() {
    let mut retried = case("a flaky");
    retried.result.earlier.push(None);
    assert!(judged_pass(&passed(vec![case("a one"), retried])).is_none());
    let mut counted = case("a counted");
    counted.result.retries = Some(1);
    assert!(judged_pass(&passed(vec![counted])).is_none());
    let mut unknown = case("a unknown");
    unknown.result.retries = None;
    assert!(judged_pass(&passed(vec![unknown])).is_none());
}

#[test]
fn a_failed_empty_or_reused_target_is_never_proved() {
    let mut failed = passed(vec![case("a one")]);
    failed.status = TargetStatus::Failed;
    assert!(judged_pass(&failed).is_none());
    assert!(judged_pass(&passed(Vec::new())).is_none());
    let mut reused = passed(vec![case("a one")]);
    reused.reused = Some(ReusedPass {
        origin: "earlier".into(),
        passed: 1,
    });
    assert!(judged_pass(&reused).is_none());
}
