//! `db copy` and `db drop`: a copy handed to any caller inside a run, such as a pytest fixture, and
//! dropped when the caller says. They open and clean up a copy exactly as `wrap-db` does. The copy's
//! lease keeps its case, so `db drop` runs a filtered `before-drop` with no `--case`. The owner the
//! hooks see is `db copy`'s caller, which outlives the short `db copy` process.

use crate::lease::{By, Lease};
use crate::lifecycle;
use crate::runfile::RunFile;
use crate::timing::{self, HandoutCopy, HandoutDrop};
use fastgate_diag::{Diagnostic, codes::db as code};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// A copy handed out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handed {
    pub name: String,
    pub shard: usize,
    pub schemas: Vec<String>,
    /// The variables a case gets, bound to this copy.
    pub env: BTreeMap<String, String>,
    /// One URL per schema.
    pub urls: Vec<String>,
    /// The password of the copy's own role, which the URLs hold too.
    pub password: String,
}

/// Make a copy in the run of `run_file` for `case`, and run `after-copy` for it.
pub fn copy(run_file: &Path, case: Option<&str>) -> fastgate_diag::Result<Handed> {
    let rf = RunFile::read(run_file)?;
    copy_in(&rf, case, caller(), None)
}

pub(crate) fn copy_in(
    rf: &RunFile,
    case: Option<&str>,
    owner: u32,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<Handed> {
    let opened = lifecycle::open_with_stop(rf, case, By::Handout, owner, stop)?;
    if rf.handout_timings {
        record_copy(rf, &opened, stop)?;
    }
    let urls = &opened.urls;
    Ok(Handed {
        name: opened.lease.name.clone(),
        shard: opened.lease.shard,
        schemas: opened.lease.schemas.clone(),
        env: opened.bound.set.clone(),
        urls: (0..urls.schemas.len())
            .filter_map(|i| urls.schema_url(i))
            .collect(),
        password: opened.lease.copy(rf).password,
    })
}

fn record_copy(
    rf: &RunFile,
    opened: &lifecycle::Opened,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    let record = HandoutCopy {
        case: opened.lease.case.as_deref(),
        copy_ms: opened.copy_ms,
        after_copy_ms: opened.after_copy_ms,
        copy_timings: opened.copy_timings,
    };
    timing::write_handout(&rf.cases_dir, &opened.lease.name, "copy", record).inspect_err(|_| {
        let _ = lifecycle::cleanup_with_stop(rf, &opened.lease, stop);
    })
}

/// Run `before-drop` and drop the copy `name` of the run of `run_file`. Only a copy this run leases
/// is dropped.
pub fn drop(run_file: &Path, name: &str) -> fastgate_diag::Result<()> {
    let rf = RunFile::read(run_file)?;
    drop_in(&rf, name, caller(), None)
}

fn caller() -> u32 {
    rustix::process::getppid().map_or(0, |pid| pid.as_raw_nonzero().get() as u32)
}

pub(crate) fn drop_in(
    rf: &RunFile,
    name: &str,
    owner: u32,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    if crate::ident::run_of_copy(name) != Some(rf.run.as_str()) || !lifecycle::leased(rf, name) {
        return Err(Diagnostic::error(
            &code::DROP_FAILED,
            format!("`{name}` is not a copy this run ({}) leases", rf.run),
        )
        .boxed());
    }
    let lease = Lease::read(&Lease::path(&rf.cases_dir, name))?;
    let birth = crate::procs::start_time(owner).ok().flatten();
    if lease.by != By::Handout
        || lease.owner_pid != owner
        || birth.is_none()
        || lease.owner_birth != birth
    {
        return Err(foreign_copy(name));
    }
    let cleaned = lifecycle::cleanup_with_stop(rf, &lease, stop);
    if !rf.handout_timings {
        return cleaned.result;
    }
    let record = HandoutDrop {
        before_drop_ms: cleaned.before_drop_ms,
        drop_ms: cleaned.drop_ms,
        drop_timings: cleaned.drop_timings,
    };
    cleaned
        .result
        .and(timing::write_handout(&rf.cases_dir, name, "drop", record))
}

pub(crate) fn foreign_copy(name: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::DROP_FAILED,
        format!("`{name}` is not leased to this client"),
    )
    .boxed()
}
