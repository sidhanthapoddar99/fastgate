//! One case on its own copy: open the copy, run the test as a child with the copy's variables,
//! forward signals to it, clean the copy up, and record the case.
//!
//! The wrapper stays the test's parent, so it is there to clean up when the test ends, even when a
//! runner stops the test with a signal. It holds the termination signals from its start; one that
//! comes before the test starts keeps the test from running, and the wrapper ends by it after its
//! cleanup. Each attempt records `started` before anything else, and
//! the wrapper refuses to run a test it could not record. A record still `started` at the session's
//! end means the wrapper died, and the session exits 3. The record holds the child's own time, so a
//! budget judges the test, not the copy and the drop. The cleanup's result is kept apart from the
//! test's: a failed cleanup leaves the copy's lease for the session's end to retry.

pub use crate::case_record::{BROKER_FAILED, CaseRecord, STARTED, broker_failures};
use crate::case_record::{record_exit, write_record};
use crate::child::Guard;
use crate::lease::By;
use crate::lifecycle::{self, Opened};
use crate::runfile::RunFile;
use fastgate_base::env;
use fastgate_diag::{Diagnostic, Severity, codes::db as code};
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::Instant;

/// How a wrapped case ended.
#[derive(Debug)]
pub struct Ended {
    /// The child's status, which the wrapper passes on.
    pub status: ExitStatus,
    pub record: CaseRecord,
    /// Problems after the test ran, such as a cleanup that failed. The test's result stands.
    pub warnings: Vec<Diagnostic>,
}

/// The case name after the option separator, after `--exact`, or at the first operand.
pub fn case_name(args: &[OsString]) -> Option<String> {
    let words: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(separator) = words.iter().position(|word| word == "--") {
        return words.get(separator + 1).cloned();
    }
    let after_exact = words
        .iter()
        .position(|w| w == "--exact")
        .and_then(|i| words.get(i + 1))
        .filter(|w| !w.starts_with('-'));
    after_exact
        .or_else(|| words.iter().find(|w| !w.starts_with('-')))
        .cloned()
}

/// Wrap `program args` as one case of the run whose file is `run_file`, in the calling process,
/// without supervising the case's descendants. Only the live tests take this path, because
/// [`wrap_scoped`] makes its caller reap every child it has, which a test process shares.
#[cfg(feature = "test-fixtures")]
pub fn wrap(
    run_file: &Path,
    program: &OsString,
    args: &[OsString],
) -> fastgate_diag::Result<Ended> {
    wrap_inner(run_file, program, args, false)
}

/// Wrap in a dedicated process which can prove its children and adopted descendants have exited.
pub fn wrap_scoped(
    run_file: &Path,
    program: &OsString,
    args: &[OsString],
) -> fastgate_diag::Result<Ended> {
    use rustix::process::{Pid, set_child_subreaper};
    set_child_subreaper(Some(Pid::INIT)).map_err(|e| {
        Diagnostic::error(
            &code::NO_START,
            format!("could not supervise test descendants: {e}"),
        )
        .boxed()
    })?;
    wrap_inner(run_file, program, args, true)
}

fn wrap_inner(
    run_file: &Path,
    program: &OsString,
    args: &[OsString],
    tracks_descendants: bool,
) -> fastgate_diag::Result<Ended> {
    // Held from here, so a signal during the copy or after-copy keeps the test from starting and
    // still lets the copy be cleaned up and the attempt recorded.
    let guard = Guard::install().map_err(|e| {
        Diagnostic::error(&code::NO_START, format!("cannot hold signals: {e}")).boxed()
    })?;
    let attempt = crate::wire::random_hex(8)
        .map_err(|e| Diagnostic::error(&code::COPY_FAILED, e.to_string()).boxed())?;
    let mut rec = CaseRecord {
        attempt,
        case: case_name(args),
        status: STARTED,
        ..CaseRecord::default()
    };
    let rf = read_run_file(run_file, &mut rec)?;
    write_record(&rf.cases_dir, &rec)?;
    let result = run(&rf, &guard, program, args, &mut rec, tracks_descendants);
    if let Err(d) = &result {
        rec.status = BROKER_FAILED;
        rec.error = Some(d.cause.clone());
    }
    write_record(&rf.cases_dir, &rec)?;
    // A signal that came before the test started ends this process by it, now that all is done.
    guard.finish();
    let (status, warnings) = result?;
    Ok(Ended {
        status,
        record: rec,
        warnings,
    })
}

/// The run file, or the error, recorded as a broker failure when its cases folder is there.
fn read_run_file(run_file: &Path, rec: &mut CaseRecord) -> fastgate_diag::Result<RunFile> {
    RunFile::read(run_file).inspect_err(|d| {
        let dir = lifecycle::cases_dir_of(run_file);
        rec.status = BROKER_FAILED;
        rec.error = Some(d.cause.clone());
        if dir.is_dir() {
            let _ = write_record(&dir, rec);
        }
    })
}

fn run(
    rf: &RunFile,
    guard: &Guard,
    program: &OsString,
    args: &[OsString],
    rec: &mut CaseRecord,
    tracks_descendants: bool,
) -> fastgate_diag::Result<(ExitStatus, Vec<Diagnostic>)> {
    let opened = lifecycle::open(rf, rec.case.as_deref(), By::Wrap, std::process::id())?;
    rec.copy = opened.lease.name.clone();
    rec.shard = opened.lease.shard;
    rec.copy_ms = opened.copy_ms;
    rec.copy_timings = opened.copy_timings;
    rec.after_copy_ms = opened.after_copy_ms;
    let child = run_child(rf, guard, &opened, program, args, rec);
    let warnings = finish_copy(rf, &opened, rec, tracks_descendants);
    let status = child?;
    record_exit(&status, rec);
    Ok((status, warnings))
}

fn finish_copy(
    rf: &RunFile,
    opened: &Opened,
    rec: &mut CaseRecord,
    tracks_descendants: bool,
) -> Vec<Diagnostic> {
    let result = if tracks_descendants && !descendants_retired() {
        Err(Diagnostic::error(
            &code::DROP_FAILED,
            "the case still has descendants, so the session will retire its copy",
        )
        .boxed())
    } else {
        cleanup_copy(rf, opened, rec, tracks_descendants)
    };
    result
        .err()
        .map(|diagnostic| {
            rec.cleanup = Some(diagnostic.cause.clone());
            Diagnostic {
                severity: Severity::Warning,
                ..*diagnostic
            }
        })
        .into_iter()
        .collect()
}

fn cleanup_copy(
    rf: &RunFile,
    opened: &Opened,
    rec: &mut CaseRecord,
    tracks_descendants: bool,
) -> fastgate_diag::Result<()> {
    if tracks_descendants && let Some(hook_ms) = lifecycle::pool::defer(rf, opened)? {
        rec.before_drop_ms = hook_ms;
        rec.drop_deferred = true;
        return Ok(());
    }
    let cleaned = lifecycle::cleanup(rf, &opened.lease);
    rec.before_drop_ms = cleaned.before_drop_ms;
    rec.drop_ms = cleaned.drop_ms;
    rec.drop_timings = cleaned.drop_timings;
    cleaned.result
}

fn descendants_retired() -> bool {
    use rustix::io::Errno;
    use rustix::process::{WaitOptions, wait};
    loop {
        match wait(WaitOptions::NOHANG) {
            Ok(Some(_)) | Err(Errno::INTR) => continue,
            Err(Errno::CHILD) => return true,
            _ => return false,
        }
    }
}

fn run_child(
    rf: &RunFile,
    guard: &Guard,
    opened: &Opened,
    program: &OsString,
    args: &[OsString],
    rec: &mut CaseRecord,
) -> fastgate_diag::Result<ExitStatus> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    opened.bound.apply(&mut cmd);
    cmd.env(env::DB_COPY_ENV, &opened.lease.name);
    cmd.env(env::DB_RUN_ENV, &rf.run);
    let started = Instant::now();
    let status = guard.run(cmd).map_err(|e| {
        Diagnostic::error(
            &code::NO_START,
            format!("cannot start the test {}: {e}", program.to_string_lossy()),
        )
        .boxed()
    })?;
    rec.child_ms = fastgate_base::time::millis(started.elapsed());
    status.ok_or_else(|| {
        Diagnostic::error(
            &code::CASE_NOT_RUN,
            format!(
                "a signal ({}) came before the test started",
                guard.interrupted().unwrap_or_default()
            ),
        )
        .boxed()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_case_name_comes_from_libtest_arguments() {
        assert_eq!(
            case_name(&os(&["--exact", "a::b", "--nocapture"])).as_deref(),
            Some("a::b")
        );
        assert_eq!(
            case_name(&os(&["--nocapture", "a::b"])).as_deref(),
            Some("a::b")
        );
        assert_eq!(
            case_name(&os(&["a::b", "--exact", "--ignored"])).as_deref(),
            Some("a::b")
        );
        assert_eq!(
            case_name(&os(&["--exact", "--logfile", "case.log", "--", "a::b"])).as_deref(),
            Some("a::b")
        );
        assert_eq!(case_name(&os(&["--list"])), None);
    }
}
