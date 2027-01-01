//! Retest a failed guest or a case that overlapped extra cases on a slot of its own.
//! A recovery after extra cases needs confirmation with fresh services.

use super::Counts;
use super::slots::Launch;
use super::workers::Desk;
use crate::builds::notes::SlotNote;
use crate::jobs::CASE_BYTES;
use crate::runner::harness::{Case, Completed};
use crate::runner::{incomplete, remaining};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::case::{CaseResult, Reported};
use fastgate_schedule::run_table::{Next, Takes};

/// The turn of a case that runs again: it needs a slot of its own, as one that failed the last time.
const AGAIN: Next = Next::Case {
    failed: true,
    takes: Takes::Unknown,
};

impl Desk<'_> {
    /// Runs `case` to the end that counts. `None` when the queue stopped before that.
    pub(super) fn counting(
        &self,
        case: &Case,
        launch: Launch,
    ) -> fastgate_diag::Result<Option<Completed>> {
        let (ctx, member) = (self.pool.ctx, self.pool.member);
        let (done, overlap) = self.ran(case, launch)?;
        if !overlap {
            return Ok(Some(done));
        }
        let result = self.retry(case);
        member.retried().map_err(|why| incomplete(ctx, why))?;
        result
    }

    fn retry(&self, case: &Case) -> fastgate_diag::Result<Option<Completed>> {
        let (ctx, member) = (self.pool.ctx, self.pool.member);
        ctx.launcher.note(&format!(
            "{} did not pass beside other work, so it runs again on a thread of its own",
            case.id
        ));
        let stop = || self.queue.stopped();
        let own = self.asker.wait(AGAIN, CASE_BYTES, &stop);
        let Some(own) = own.map_err(|why| incomplete(ctx, why))? else {
            return remaining(ctx, self.pool.deadline).map(|_| None);
        };
        let (mut done, _) = self.ran(case, own)?;
        if self.counts.retried(&mut done) {
            member.own_slots().map_err(|why| incomplete(ctx, why))?;
        }
        Ok(Some(done))
    }
}

impl Counts {
    /// A second failure stands. A second pass cannot answer a later run.
    fn retried(&self, done: &mut Completed) -> bool {
        let Some(row) = &mut done.row else {
            return false;
        };
        row.retries = Some(1);
        if row.reported != Reported::Passed || !done.faults.is_empty() {
            return false;
        }
        let mut passed = lock(&self.passed_alone);
        let first = passed.is_empty();
        passed.insert(row.id.clone());
        first
    }
}

/// A fresh run must never obscure another case's failure.
pub(super) fn report(target: &str, counts: &Counts, run: &mut super::Run, note: Option<&SlotNote>) {
    let cases = lock(&counts.passed_alone);
    if cases.is_empty() {
        return;
    }
    let names: Vec<_> = cases.iter().take(3).map(|id| format!("`{id}`")).collect();
    let mut names = names.join(", ");
    if cases.len() > 3 {
        names.push_str(&format!(" and {} more", cases.len() - 3));
    }
    let mut text = format!(
        "In `{target}`, {names} failed beside extra tests and passed without them, so the group \
         runs without extra tests. Raise the limit of what they share, or set `at-once` in its service."
    );
    if let Some(note) = note
        && let Err(why) = note.save(fastgate_base::time::now_ms())
    {
        text.push_str(&format!(
            " The next run starts extra tests again, because this could not be saved ({why})."
        ));
    }
    let failed = |r: &CaseResult| matches!(r.reported, Reported::Failed | Reported::TimedOut);
    if !run.rows.iter().any(failed) {
        run.faults.push(Diagnostic::error(&code::EXTRA_CASES, text));
    } else {
        run.warnings
            .push(Diagnostic::warning(&code::FLAKY_CASE, text).of_check(target));
    }
}

#[test]
fn a_large_recovery_names_only_the_first_three_cases() {
    use fastgate_run::case::CaseId;

    let counts = Counts::default();
    lock(&counts.passed_alone).extend((0..13).map(|i| CaseId(format!("case_{i:02}"))));
    let mut run = super::Run::default();
    report("suite", &counts, &mut run, None);
    assert_eq!(run.faults[0].code.id, code::EXTRA_CASES.id);
    let said = &run.faults[0].cause;
    assert!(said.contains("`case_00`, `case_01`, `case_02` and 10 more"));
    assert!(!said.contains("case_03"));
}

#[test]
fn a_recovery_does_not_hide_a_different_failure() {
    use fastgate_run::case::{CaseId, CaseResult};

    let counts = Counts::default();
    let make = |name: &str, result| CaseResult::new(CaseId(name.into()), result, None);
    let mut recovery = Completed {
        row: Some(make("a", Reported::Passed)),
        faults: vec![],
    };
    assert!(counts.retried(&mut recovery));
    let mut run = super::Run::default();
    run.rows.push(recovery.row.unwrap());
    run.rows.push(make("b", Reported::Failed));
    report("suite", &counts, &mut run, None);
    assert!(run.faults.is_empty());
    assert_eq!(run.warnings[0].code.id, code::FLAKY_CASE.id);
}

#[test]
fn a_guest_retry_counts_once_and_only_a_recovery_warns() {
    use fastgate_run::case::{CaseId, CaseResult};

    for reported in [Reported::Passed, Reported::Failed, Reported::TimedOut] {
        let counts = Counts::default();
        let id = CaseId("suite one".into());
        let mut row = CaseResult::new(id.clone(), reported, None);
        row.retries = Some(0);
        let mut done = Completed {
            row: Some(row),
            faults: Vec::new(),
        };
        assert_eq!(counts.retried(&mut done), reported == Reported::Passed);
        let row = done.row.unwrap();
        assert_eq!((row.reported, row.retries), (reported, Some(1)));
        assert_eq!(
            lock(&counts.passed_alone).contains(&id),
            reported == Reported::Passed
        );
    }
}
