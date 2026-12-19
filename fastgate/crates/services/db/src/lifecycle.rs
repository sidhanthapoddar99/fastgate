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

pub(crate) mod pool;
mod setup;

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
    if let Some(hook) = rf.before_rename.as_ref().filter(|h| h.matches(case)) {
        setup::invoke(rf, &urls, &bound, &mut lease, hook, "before-rename", stop)?;
        // The project has already connected. Use only the copy's own privileges from now on.
        rename_as_borrower(rf, &lease)?;
    }
    if let Some(hook) = rf.after_copy.as_ref().filter(|h| h.matches(case)) {
        setup::invoke(rf, &urls, &bound, &mut lease, hook, "after-copy", stop)?;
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

fn rename_as_borrower(rf: &RunFile, lease: &Lease) -> fastgate_diag::Result<()> {
    let mut target = rf.target(lease.shard, &lease.name);
    target.user = lease.name.clone();
    target.password = Some(rf.copy_password(&lease.name));
    Conn::connect(&target)
        .and_then(|mut db| db.execute(&copy::rename_sql(&rf.schemas, &lease.schemas)))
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

/// Write a lease, then create its copy; a taken name loses its lease and a new one is drawn.
fn lease_and_create(
    rf: &RunFile,
    case: Option<&str>,
    by: By,
    owner_pid: u32,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Lease> {
    let shared = rf.shared_shards;
    let isolated = rf
        .createdb_cases
        .iter()
        .position(|id| Some(id.as_str()) == case);
    let _admitted = elapsed(&mut timings.admission_us, || admitted(rf))?;
    if isolated.is_none()
        && let Some(lease) = pool::borrow(rf, shared, case, by, owner_pid, timings)?
    {
        return Ok(lease);
    }
    let shard = match isolated {
        Some(index) => shared + index,
        None => pick_shared_shard(shared)?,
    };
    for _ in 0..copy::DRAWS {
        let planned =
            copy::plan_with(&rf.run, rf.schemas.len(), |name| Ok(rf.copy_password(name)))?;
        let lease = Lease::new(&planned, shard, case, by, owner_pid);
        if !reserve_case(rf, &lease, timings)? {
            continue;
        }
        let options = copy::Options {
            limit: Some(rf.connection_limit),
            createdb: isolated.is_some(),
            standby: false,
            defer_rename: rf
                .before_rename
                .as_ref()
                .is_some_and(|hook| hook.matches(case)),
        };
        if create_reserved(rf, &lease, &planned, options, timings)? {
            return Ok(lease);
        }
    }
    Err(copy::all_taken())
}

fn create_reserved(
    rf: &RunFile,
    lease: &Lease,
    planned: &copy::Copy,
    options: copy::Options,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<bool> {
    let shard = lease.shard;
    let until = rf.within.as_ref().map(|within| within.until);
    // The connection is let go between two tries, because the server has few for its broker.
    let reserved = capacity::when_free(until, || {
        let mut mgmt = registered_management(rf, shard, timings)?;
        capacity::take(rf, &mut mgmt).map(|()| mgmt)
    });
    let mut mgmt = match reserved {
        Ok(connection) => connection,
        Err(e) => {
            retire_lease(rf, &lease.name)?;
            return Err(e);
        }
    };
    let target = |d: &str| rf.target(shard, d);
    match copy::create_with_options(
        &mut mgmt,
        &target,
        &rf.template,
        &rf.schemas,
        planned,
        options,
        timings,
    ) {
        Ok(Created::Made) => Ok(true),
        Ok(Created::Taken) => {
            capacity::give_back(rf, &mut mgmt)?;
            drop(mgmt);
            retire_lease(rf, &lease.name).map(|()| false)
        }
        Err(e) => {
            let discarded = copy::drop_copy(&mut mgmt, planned)
                .and_then(|()| capacity::give_back(rf, &mut mgmt))
                .is_ok();
            drop(mgmt);
            if discarded {
                let _ = retire_lease(rf, &lease.name);
            }
            Err(e)
        }
    }
}

fn registered_management(
    rf: &RunFile,
    shard: usize,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<Conn> {
    let mut connection = elapsed(&mut timings.management_connect_us, || management(rf, shard))?;
    let registered = elapsed(&mut timings.admission_us, || {
        crate::records::has_registration(&mut connection, &rf.run, &rf.queue_run)
            .map_err(|e| crate::server::sql_error("verify the run's active reservation", &e))
    })?;
    if registered {
        Ok(connection)
    } else {
        Err(ended_run(rf))
    }
}

fn reserve_case(
    rf: &RunFile,
    lease: &Lease,
    timings: &mut CopyTimings,
) -> fastgate_diag::Result<bool> {
    let _held = elapsed(&mut timings.admission_us, || case_width(rf))?;
    elapsed(&mut timings.admission_us, || check_width(rf, false))?;
    if lease.shard >= rf.shared_shards {
        for path in crate::lease::list(&rf.cases_dir)? {
            if Lease::read(&path)?.shard == lease.shard {
                return Err(Diagnostic::error(
                    &code::SERVER_FULL,
                    "the CREATEDB case's isolated shard already has a copy",
                )
                .boxed());
            }
        }
    }
    elapsed(&mut timings.lease_write_us, || lease.reserve(&rf.cases_dir))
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

/// Clean up after an open that failed, and return its error with the cleanup's added.
fn after_failed_open(
    rf: &RunFile,
    lease: &Lease,
    bound: Option<&Bound>,
    e: Box<Diagnostic>,
    stop: Option<&AtomicBool>,
) -> Box<Diagnostic> {
    if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
        return e;
    }
    match clean(rf, lease, bound, stop).result {
        Ok(()) => e,
        Err(c) => (*e)
            .note(format!("and its copy is not cleaned up yet: {}", c.cause))
            .boxed(),
    }
}

/// Clean up the copy of `lease`: `before-drop`, the drop, then the lease.
pub fn cleanup(rf: &RunFile, lease: &Lease) -> Cleaned {
    cleanup_with_stop(rf, lease, None)
}

pub(crate) fn cleanup_with_stop(rf: &RunFile, lease: &Lease, stop: Option<&AtomicBool>) -> Cleaned {
    let bound = bound_for(rf, &urls(rf, lease), lease).ok();
    clean(rf, lease, bound.as_ref(), stop)
}

fn clean(rf: &RunFile, lease: &Lease, bound: Option<&Bound>, stop: Option<&AtomicBool>) -> Cleaned {
    let lock = copy_lock(rf, &lease.name);
    let result = lock.and_then(|held| {
        let record = Lease::path(&rf.cases_dir, &lease.name);
        if record
            .try_exists()
            .map_err(|e| crate::server::state_error(&record, "read", &e))?
        {
            let lease = Lease::read(&record)?;
            if lease.hook_in_flight {
                return Err(hook_may_be_borrowing());
            }
            let cleaned = clean_locked(rf, lease, bound, stop);
            drop(held);
            return Ok(cleaned);
        }
        Ok(clean_without_sql(Ok(())))
    });
    result.unwrap_or_else(|e| clean_without_sql(Err(e)))
}

fn clean_without_sql(result: fastgate_diag::Result<()>) -> Cleaned {
    Cleaned {
        before_drop_ms: 0,
        drop_ms: 0,
        drop_timings: DropTimings::default(),
        result,
    }
}

fn clean_locked(
    rf: &RunFile,
    mut lease: Lease,
    bound: Option<&Bound>,
    stop: Option<&AtomicBool>,
) -> Cleaned {
    let urls = urls(rf, &lease);
    let mut drop_timings = DropTimings::default();
    let mut before_drop_ms = 0;
    let mut drop_ms = 0;
    let copy = lease.copy(rf);
    let hook = bound
        .zip(rf.before_drop.as_ref())
        .filter(|(_, hook)| !lease.before_drop_done && hook.matches(lease.case.as_deref()));
    let width = if hook.is_some() && !lease.online() {
        case_width(rf)
    } else {
        Ok(None)
    };
    let result = width
        .and_then(|width| {
            let mut mgmt = elapsed(&mut drop_timings.management_connect_us, || {
                management(rf, lease.shard)
            })?;
            let started = Instant::now();
            if let Some((bound, hook)) = hook
                && copy::published(&mut mgmt, &copy)?
            {
                connect_for_cleanup(rf, &mut lease, &mut mgmt)?;
                drop(width);
                drop(mgmt);
                let before = before_drop(rf, &urls, bound, &mut lease, hook, stop);
                before_drop_ms = fastgate_base::time::millis(started.elapsed());
                before?;
                mgmt = elapsed(&mut drop_timings.management_connect_us, || {
                    management(rf, lease.shard)
                })?;
            } else {
                drop(width);
            }
            let dropping = Instant::now();
            let dropped = copy::drop_timed(&mut mgmt, &copy, &mut drop_timings);
            drop_ms =
                (dropping.elapsed().as_micros() as u64 + drop_timings.management_connect_us) / 1000;
            dropped.map(|()| mgmt)
        })
        .and_then(|mut mgmt| {
            elapsed(&mut drop_timings.lease_remove_us, || {
                retire_lease(rf, &lease.name)
            })?;
            capacity::give_back(rf, &mut mgmt)
        });
    Cleaned {
        before_drop_ms,
        drop_ms,
        drop_timings,
        result,
    }
}

fn before_drop(
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &mut Lease,
    hook: &crate::spec::Hook,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    setup::invoke(rf, urls, bound, lease, hook, "before-drop", stop)?;
    lease.before_drop_done = true;
    lease.write(&rf.cases_dir)
}

fn connect_for_cleanup(
    rf: &RunFile,
    lease: &mut Lease,
    management: &mut Conn,
) -> fastgate_diag::Result<()> {
    if lease.online() {
        return Ok(());
    }
    let retiring = rf.closing_path().is_file();
    if lease.transition == Some(Transition::Parking) {
        crate::access::change(rf, lease, management, true, retiring)?;
    }
    crate::access::change(rf, lease, management, false, retiring)
}

/// Clean up every copy the run of `rf` still leases. Returns the copies cleaned and the failures.
pub(crate) fn cleanup_all(
    rf: &RunFile,
    available: &[usize],
    borrowers: crate::Borrowers<'_>,
) -> (Vec<String>, Vec<Diagnostic>) {
    let paths = match crate::lease::list(&rf.cases_dir) {
        Ok(p) => p,
        Err(e) => return (Vec::new(), vec![*e]),
    };
    let mut cleaned = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        match Lease::read(&path).and_then(|mut lease| {
            if lease.hook_in_flight {
                let retired = rf.worker_scope.as_ref().is_some_and(|scope| {
                    borrowers.proof(scope) == fastgate_queue::TreeState::Exited
                });
                if !retired {
                    return Err(hook_may_be_borrowing());
                }
                lease.hook_in_flight = false;
                lease.write(&rf.cases_dir)?;
            }
            let result = if lease.shard >= rf.ports.len()
                || crate::ident::run_of_copy(&lease.name) != Some(rf.run.as_str())
            {
                Err(
                    Diagnostic::error(&code::DROP_FAILED, "the copy lease does not match the run")
                        .boxed(),
                )
            } else if available.contains(&lease.shard) {
                cleanup(rf, &lease).result
            } else {
                // Docker confirmed this shard is absent. Its old port is never contacted.
                Lease::remove(&rf.cases_dir, &lease.name)
            };
            Ok((result, lease.name))
        }) {
            Ok((Ok(()), name)) => cleaned.push(name),
            Ok((Err(e), _)) | Err(e) => failures.push(*e),
        }
    }
    (cleaned, failures)
}

fn hook_may_be_borrowing() -> Box<Diagnostic> {
    Diagnostic::error(
        &code::DROP_FAILED,
        "the fixture worker did not acknowledge its hook and its queue scope has not been verified retired",
    ).boxed()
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
    }
}

/// The variables of the copy's test and hooks, over this process's own. A target's own variables
/// stand between the two, without those that lead to another database.
fn bound_for(rf: &RunFile, urls: &Urls, lease: &Lease) -> fastgate_diag::Result<Bound> {
    let copy = lease.copy(rf);
    let own = || rf.within.iter().flat_map(|within| &within.env);
    let own_os = own().map(|(name, value)| (name.into(), value.into()));
    let mut bound = crate::bind::bind(
        std::env::vars_os().chain(own_os),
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

fn run_hook(
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &mut Lease,
    argv: &[String],
    which: &str,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    let failure = |why: &str| hook_error(which, urls, vec![why.to_owned()]);
    if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
        return Err(failure("the fixture exchange was cancelled"));
    }
    // Recovery must still clean the original borrower's resources after it has exited.
    if which != "before-drop" && !lease.owned_by(lease.owner_pid) {
        return Err(failure("the copy owner is no longer verifiably live"));
    }
    let log = rf.cases_dir.join(format!("{}.log", urls.database));
    if let Some(socket) = &rf.hook_socket {
        lease.hook_in_flight = true;
        lease.write(&rf.cases_dir)?;
        let mut environment = bound.set.clone();
        environment.extend(owner_variables(lease).map(|(key, value)| (key.to_owned(), value)));
        let request = crate::hook_worker::Request {
            phase: which,
            arguments: argv,
            case: lease.case.as_deref(),
            name: &lease.name,
            owner_pid: lease.owner_pid,
            schemas: &lease.schemas,
            urls: (0..urls.schemas.len())
                .filter_map(|i| urls.schema_url(i))
                .collect(),
            environment: &environment,
        };
        let copy = lease.copy(rf);
        let call = socket.call(&request, &log, &[&rf.password, &copy.password], stop);
        if call.as_ref().is_none_or(|reply| reply.finished) {
            lease.hook_in_flight = false;
            lease.write(&rf.cases_dir)?;
        }
        if let Some(reply) = call {
            return reply.result.map_err(|notes| hook_error(which, urls, notes));
        }
    }
    run_hook_command(rf, urls, bound, lease, argv, which, &log)
}

fn owner_variables(lease: &Lease) -> [(&'static str, String); 2] {
    [
        (env::DB_WRAPPER_PID_ENV, lease.owner_pid.to_string()),
        (
            env::DB_WRAPPER_BIRTH_ENV,
            lease.owner_birth.clone().unwrap_or_default(),
        ),
    ]
}

fn run_hook_command(
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &Lease,
    argv: &[String],
    which: &str,
    log: &Path,
) -> fastgate_diag::Result<()> {
    let [pid, birth] = owner_variables(lease);
    let extra = [
        (env::DB_CASE_ENV, lease.case.clone().unwrap_or_default()),
        pid,
        birth,
        (env::DB_HOOK_ENV, which.to_owned()),
        (env::DB_RUN_ENV, rf.run.clone()),
    ];
    let copy = lease.copy(rf);
    let run = crate::hook::Run {
        argv,
        cwd: &rf.project_root,
        env: &std::collections::BTreeMap::new(),
        urls,
        extra: &extra,
        log,
        base: crate::hook::Base::Bound(bound),
        secrets: &[&rf.password, &copy.password],
    };
    crate::hook::run(&run).map_err(|notes| hook_error(which, urls, notes))
}

fn hook_error(which: &str, urls: &Urls, notes: Vec<String>) -> Box<Diagnostic> {
    let diagnostic = Diagnostic::error(
        &code::HOOK_FAILED,
        format!("the {which} hook failed for copy {}", urls.database),
    );
    notes.into_iter().fold(diagnostic, Diagnostic::note).boxed()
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
