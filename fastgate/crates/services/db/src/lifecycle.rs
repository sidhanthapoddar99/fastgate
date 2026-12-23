//! A copy from its lease to its drop, one implementation for `wrap-db` and for `db copy` and
//! `db drop`, and for the session's end and `db gc`, which clean up what their owners left.
//!
//! Opening writes the lease before `CREATE DATABASE`, makes the copy, binds the case's variables to
//! it and runs `after-copy`. The management connection is closed before the test starts, so a
//! running test holds no broker connection. Cleanup reads only the lease and the run file. It runs
//! `before-drop`, drops the copy and its role, and removes the lease only when both succeeded, so a
//! cleanup can always run again. A copy whose binding fails never ran `after-copy`, so its cleanup
//! runs no `before-drop`.
//!
//! A run's admissions close when it ends: opening a copy holds the run's admissions lock shared and
//! makes the copy only while the run file is still there, and ending the run holds it exclusively
//! from its first cleanup until the run file is gone. So a process that kept the run file in memory
//! cannot make a copy nobody will drop.

use crate::bind::Bound;
use crate::capacity;
use crate::copy::{self, Created};
use crate::lease::{By, Lease, Transition};
use crate::runfile::RunFile;
use crate::spec::Urls;
use crate::timing::{CopyTimings, DropTimings, elapsed};
use crate::wire::Conn;
use fastgate_base::env;
use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

mod cleanup;
mod create;
mod hooks;
pub(crate) mod pool;
#[cfg(test)]
mod rooms;
mod setup;

pub use cleanup::cleanup;
use cleanup::{after_failed_open, before_drop, clean_locked};
pub(crate) use cleanup::{cleanup_all, cleanup_with_stop};
use create::{create_reserved, lease_and_create, registered_management};
use hooks::{hook_error, run_hook};

#[cfg(test)]
mod hook_owner;

/// An open copy, ready for its test.
#[derive(Debug)]
pub struct Opened {
    pub lease: Lease,
    pub urls: Urls,
    pub bound: Bound,
    pub copy_ms: u64,
    pub copy_timings: CopyTimings,
    pub after_copy_ms: u64,
}

/// How a cleanup went.
#[derive(Debug)]
pub struct Cleaned {
    pub before_drop_ms: u64,
    pub drop_ms: u64,
    pub drop_timings: DropTimings,
    /// Why the cleanup is not done. The lease stays, so it can run again.
    pub result: fastgate_diag::Result<()>,
}

/// Open a copy of the run of `rf` for `case`, made by `by` and owned by the process `owner_pid`.
pub fn open(
    rf: &RunFile,
    case: Option<&str>,
    by: By,
    owner_pid: u32,
) -> fastgate_diag::Result<Opened> {
    open_with_stop(rf, case, by, owner_pid, None)
}

pub(crate) fn open_with_stop(
    rf: &RunFile,
    case: Option<&str>,
    by: By,
    owner_pid: u32,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<Opened> {
    refuse_unknown_case(rf, case)?;
    let started = Instant::now();
    let mut copy_timings = CopyTimings::default();
    let mut lease = lease_and_create(rf, case, by, owner_pid, &mut copy_timings)?;
    let copy_ms = fastgate_base::time::millis(started.elapsed());
    let urls = urls(rf, &lease);
    let bound = match bound_for(rf, &urls, &lease) {
        Ok(b) => b,
        Err(e) => return Err(after_failed_open(rf, &lease, None, e, stop)),
    };
    let hooks = Instant::now();
    if let Err(e) = prepare(rf, case, &urls, &bound, &mut lease, stop) {
        return Err(after_failed_open(rf, &lease, Some(&bound), e, stop));
    }
    Ok(Opened {
        lease,
        urls,
        bound,
        copy_ms,
        copy_timings,
        after_copy_ms: fastgate_base::time::millis(hooks.elapsed()),
    })
}

fn prepare(
    rf: &RunFile,
    case: Option<&str>,
    urls: &Urls,
    bound: &Bound,
    lease: &mut Lease,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    if let Some(hook) = rf.before_rename.as_ref().filter(|h| h.matches(case)) {
        setup::invoke(rf, urls, bound, lease, hook, "before-rename", stop)?;
        // The project has already connected. Use only the copy's own privileges from now on.
        rename_as_borrower(rf, lease)?;
    }
    if let Some(hook) = rf.after_copy.as_ref().filter(|h| h.matches(case)) {
        setup::invoke(rf, urls, bound, lease, hook, "after-copy", stop)?;
    }
    Ok(())
}

fn rename_as_borrower(rf: &RunFile, lease: &Lease) -> fastgate_diag::Result<()> {
    let mut target = rf.target(lease.shard, &lease.name);
    target.user = lease.name.clone();
    target.password = Some(rf.copy_password(&lease.name));
    Conn::connect(&target)
        .and_then(|mut db| {
            db.execute(&copy::rename_sql(&rf.schemas, &lease.schemas))?;
            db.end()
        })
        .map_err(|e| crate::server::sql_error("rename the reserved schemas", &e))
}

/// A hook with a `cases` filter cannot be matched without the case's name, and skipping it would
/// leave the case without what the hook makes.
fn refuse_unknown_case(rf: &RunFile, case: Option<&str>) -> fastgate_diag::Result<()> {
    let filtered = [&rf.before_rename, &rf.after_copy, &rf.before_drop]
        .into_iter()
        .flatten()
        .any(|h| !h.cases.is_empty());
    if case.is_none() && filtered {
        return Err(Diagnostic::error(
            &code::HOOK_FAILED,
            "the case's name is unknown, and a hook of this database runs only for some cases",
        )
        .boxed());
    }
    Ok(())
}

pub(crate) fn case_width(rf: &RunFile) -> fastgate_diag::Result<Option<crate::lock::Held>> {
    let path = rf.cases_dir.join("case-width.lock");
    crate::lock::acquire(&path, crate::lock::Mode::Exclusive)
        .map(Some)
        .map_err(|e| crate::server::state_error(&path, "locked", &e))
}

pub(crate) fn copy_lock(rf: &RunFile, name: &str) -> fastgate_diag::Result<crate::lock::Held> {
    if crate::ident::run_of_copy(name) != Some(rf.run.as_str()) {
        return Err(Diagnostic::error(&code::BAD_STATE, "the name is outside this run").boxed());
    }
    let path = rf.cases_dir.join(format!("{name}.lock"));
    crate::lock::acquire(&path, crate::lock::Mode::Exclusive)
        .map_err(|e| crate::server::state_error(&path, "locked", &e))
}

/// Check the active or parked half of the run's lease budget while holding its width lock.
pub(crate) fn check_width(rf: &RunFile, parked: bool) -> fastgate_diag::Result<()> {
    let width = rf.active_width;
    let mut count = 0;
    for path in crate::lease::list(&rf.cases_dir)? {
        if Lease::read(&path)?.charges(parked) {
            count += 1;
        }
    }
    if count >= width {
        let kind = if parked { "parked " } else { "" };
        return Err(Diagnostic::error(
            &code::SERVER_FULL,
            format!("run {} has all {width} {kind}case copies in use", rf.run),
        )
        .boxed());
    }
    Ok(())
}

fn retire_lease(rf: &RunFile, name: &str) -> fastgate_diag::Result<()> {
    let _held = case_width(rf)?;
    Lease::remove(&rf.cases_dir, name)
}

/// The run's admissions lock, held shared, while the run is open. An ended run makes no copy.
pub(crate) fn admitted(rf: &RunFile) -> fastgate_diag::Result<crate::lock::Held> {
    let path = admissions(rf);
    let held = crate::lock::acquire(&path, crate::lock::Mode::Shared)
        .map_err(|e| crate::server::state_error(&path, "locked", &e))?;
    let active = rf.cases_dir.with_extension("json").is_file()
        && std::fs::symlink_metadata(rf.closing_path())
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if !active {
        return Err(ended_run(rf));
    }
    Ok(held)
}

fn ended_run(rf: &RunFile) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COPY_FAILED,
        format!(
            "run {} has ended or has no active registration, so it makes no more copies",
            rf.run
        ),
    )
    .boxed()
}

/// The lock that closes the run of `rf` to new copies while it ends.
pub fn admissions(rf: &RunFile) -> std::path::PathBuf {
    rf.cases_dir.join("admissions.lock")
}

/// Whether `name` is one of the copies the run of `rf` leases.
pub fn leased(rf: &RunFile, name: &str) -> bool {
    Lease::path(&rf.cases_dir, name).exists()
}

/// The URLs of the copy of `lease`, signing in as its own role.
pub fn urls(rf: &RunFile, lease: &Lease) -> Urls {
    Urls {
        server: lease.copy(rf).server_url(rf.ports[lease.shard]),
        database: lease.name.clone(),
        schemas: lease.schemas.clone(),
        root: rf.project_root.clone(),
        container: rf.containers.get(lease.shard).cloned(),
    }
}

/// The variables of the copy's test and hooks, over this process's own. A target's own variables
/// stand between the two, without those that lead to another database. A target's own variable
/// hides an inherited one of its name before either is judged, as in the pass key and the record.
fn bound_for(rf: &RunFile, urls: &Urls, lease: &Lease) -> fastgate_diag::Result<Bound> {
    let copy = lease.copy(rf);
    let own = || rf.launch_env().into_iter().flat_map(|launch| &launch.set);
    let own_os = own().map(|(name, value)| (name.into(), value.into()));
    let ambient = std::env::vars_os();
    let inherited: Vec<_> = match rf.launch_env() {
        Some(launch) => launch
            .inherits(ambient)
            .filter(|(name, _)| {
                name.to_str()
                    .is_none_or(|name| !launch.set.contains_key(name))
            })
            .collect(),
        None => ambient.collect(),
    };
    let mut bound = crate::bind::bind(
        inherited.into_iter().chain(own_os),
        &rf.env,
        urls,
        &copy,
        rf.ports[lease.shard],
    )
    .map_err(|e| {
        Diagnostic::error(
            &code::NOT_THE_COPY,
            crate::hook::mask(&e, &[&rf.password, &copy.password]),
        )
        .boxed()
    })?;
    for (name, value) in own() {
        if !bound.remove.iter().any(|gone| gone == name.as_str()) {
            let set = bound.set.entry(name.clone());
            set.or_insert_with(|| value.clone());
        }
    }
    Ok(bound)
}

/// Tries a failed cleanup once more, which is as safe as the first try once nothing of the copy
/// runs. A second failure strands the copy: its reservation may hold the server's room, so its
/// session gives no more copies. Returns the first failure, and whether the second failed too.
pub(crate) fn once_more(
    rf: &RunFile,
    first: fastgate_diag::Result<()>,
    again: impl FnOnce() -> fastgate_diag::Result<()>,
) -> Option<(Box<Diagnostic>, bool)> {
    let failed = first.err()?;
    let stranded = again().is_err();
    if stranded {
        strand(rf);
    }
    Some((failed, stranded))
}

/// Marks the session of `rf` as holding a copy or a room it could not return, so it gives no
/// more copies.
pub(crate) fn strand(rf: &RunFile) {
    if let Some(within) = &rf.within {
        within.stranded.set();
    }
}

fn management(rf: &RunFile, shard: usize) -> fastgate_diag::Result<Conn> {
    rf.management(shard)
        .map_err(|e| crate::server::sql_error("reach the test server", &e))
}

fn pick_shared_shard(shards: usize) -> fastgate_diag::Result<usize> {
    if shards == 1 {
        return Ok(0);
    }
    let hex = crate::wire::random_hex(2)
        .map_err(|e| Diagnostic::error(&code::COPY_FAILED, e.to_string()).boxed())?;
    Ok(usize::from_str_radix(&hex, 16).unwrap_or(0) % shards)
}

/// The cases folder of a run file that may not read: it sits beside it, `<run>.json`.
pub fn cases_dir_of(run_file: &Path) -> std::path::PathBuf {
    run_file.with_extension("")
}
