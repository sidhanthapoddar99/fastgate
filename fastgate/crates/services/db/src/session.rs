//! A database run: it starts or finds the server, builds the template on each shard, records the
//! run, writes the run file, and holds the server shared until it closes. Closing drops the run's
//! leftover copies and ends its record.

use crate::capacity::Grant;
use crate::hook_worker::Worker;
use crate::ident;
use crate::records::{self, RunRow};
use crate::runfile::{FORMAT, RunFile};
use crate::server::{self, Server, sql_error};
use crate::spec::Database;
use crate::template;
use crate::wire::literal;
use crate::{BorrowerMaintenance, Borrowers};
use fastgate_queue::{Lease, Queue, Store, TreeState};
use fastgate_schedule::{Request, Wait};
use std::path::{Path, PathBuf};

mod registration;
use registration::write_run_file;

/// Optional resource limits for a database run.
#[derive(Debug, Default)]
pub struct SessionOptions {
    pub capacity: Option<crate::Capacity>,
    /// Exact case names that exercise CREATE DATABASE on the throwaway server.
    pub createdb_cases: Vec<String>,
    /// Write separate copy and drop timings for callers that manage their own test results.
    pub handout_timings: bool,
    pub pool_copies: u32,
    /// The socket path and the expected PID of the session-local fixture worker.
    pub hook_socket: Option<(PathBuf, u32)>,
}

/// What opening a run did, for its report.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Opened {
    pub run: String,
    pub identity: String,
    pub template: String,
    /// The template build's time on each shard, or `None` when it was already built.
    pub built_ms: Vec<Option<u64>>,
    pub run_file: PathBuf,
}

/// An open run. [`Session::close`] ends it; a run that is dropped without closing leaves its copies
/// to `db gc`, which drops them once the run's processes are gone.
#[derive(Debug)]
pub struct Session {
    server: Server,
    /// The session's own share of the machine. `None` for a session that a run opened inside its
    /// own.
    lease: Option<Lease>,
    store: Store,
    maintenance: BorrowerMaintenance,
    pub file: RunFile,
    pub opened: Opened,
}

/// Build results and the shared server lock for the managed command's lifetime.
#[derive(Debug)]
pub struct Prepared {
    pool: Option<crate::lifecycle::pool::Worker>,
    _server: Server,
    pub built_ms: Vec<Option<u64>>,
}

impl Prepared {
    /// Stop background copy work before the admitted command returns and releases its server pin.
    pub fn close_pool(mut self) -> fastgate_diag::Result<()> {
        self.pool.as_mut().map_or(Ok(()), |pool| pool.close())
    }
}

impl Session {
    /// Open a run with a queue reservation for the server and an optional case width, and build
    /// its templates in the calling process. Only the live tests take this path: a command builds
    /// them in [`Session::prepare_scoped`], inside the run's own scope.
    #[cfg(feature = "test-fixtures")]
    pub fn open_with(
        db_dir: &Path,
        db: &Database,
        options: &SessionOptions,
        queue: &Queue,
        request: Request,
        maintenance: BorrowerMaintenance,
    ) -> fastgate_diag::Result<Session> {
        Self::reserve(db_dir, db, options, queue, request, maintenance)?
            .with_templates(db, |session| drop(session.close()))
    }

    /// Opens a session inside the run of `lease`, which the caller is a worker of, and builds its
    /// templates. The caller ends every case before it closes the session.
    pub(crate) fn within(
        db_dir: &Path,
        db: &Database,
        (lease, maintenance): (&Lease, BorrowerMaintenance),
        within: crate::target::Within,
        createdb_cases: Vec<String>,
        on_error: impl FnOnce(Self),
    ) -> fastgate_diag::Result<Session> {
        let borrowers = Borrowers::new(lease.store(), maintenance);
        let isolated = createdb_cases.len();
        let server = server::ensure_with_isolation(db_dir, &db.server, isolated, Some(borrowers))?;
        crate::gc::ended_runs(&server, borrowers);
        let start = Self::register_target(db_dir, db, &server, lease, within, createdb_cases);
        let (file, opened) = match start {
            Ok(ready) => ready,
            Err(error) if isolated > 0 => return Err(rollback_workers(server, error)),
            Err(error) => return Err(error),
        };
        let session = Session {
            server,
            lease: None,
            store: lease.store().clone(),
            maintenance,
            file,
            opened,
        };
        session.with_templates(db, on_error)
    }

    fn register_target(
        db_dir: &Path,
        db: &Database,
        server: &Server,
        lease: &Lease,
        within: crate::target::Within,
        createdb_cases: Vec<String>,
    ) -> fastgate_diag::Result<(RunFile, Opened)> {
        let grant = if createdb_cases.is_empty() {
            Grant::per_case(server, lease.threads())?
        } else {
            Grant::workers(server)?
        };
        let options = SessionOptions {
            createdb_cases,
            ..SessionOptions::default()
        };
        Self::prepare(
            (db_dir, db, &options),
            server,
            (lease, grant),
            (None, None),
            Some(within),
        )
    }

    pub(crate) fn worker_record(&self) -> Option<server::Record> {
        (!self.file.createdb_cases.is_empty()).then(|| self.server.record.clone())
    }

    fn with_templates(
        mut self,
        db: &Database,
        on_error: impl FnOnce(Self),
    ) -> fastgate_diag::Result<Session> {
        match prepare_templates(&self.server, db, &self.file.template) {
            Ok(built) => self.opened.built_ms = built,
            Err(e) => {
                on_error(self);
                return Err(e);
            }
        }
        Ok(self)
    }

    /// Register resources before starting the command and the setup that prepares its databases.
    pub fn reserve(
        db_dir: &Path,
        db: &Database,
        options: &SessionOptions,
        queue: &Queue,
        mut request: Request,
        maintenance: BorrowerMaintenance,
    ) -> fastgate_diag::Result<Session> {
        if db.before_rename.is_some()
            && (options.pool_copies > 0 || !options.createdb_cases.is_empty())
        {
            return Err(bad_state("before-rename requires ordinary unpooled copies"));
        }
        if options.pool_copies > 0
            && (options.pool_copies > crate::lifecycle::pool::MAX_DEPTH
                || options
                    .capacity
                    .is_none_or(|c| options.pool_copies > c.test_threads))
        {
            return Err(bad_state(
                "pool copies require a sized run and fit within its width (at most four)",
            ));
        }
        let worker = options
            .hook_socket
            .as_ref()
            .map(|(path, pid)| Worker::ready(path, *pid))
            .transpose()?;
        let worker_scope = options
            .hook_socket
            .as_ref()
            .map(|(_, pid)| queue.inherited_peer(*pid))
            .transpose()?
            .flatten();
        let isolated = options
            .createdb_cases
            .iter()
            .collect::<std::collections::BTreeSet<_>>();
        if !isolated.is_empty() && options.capacity.is_none() {
            return Err(bad_state("CREATEDB cases need a reserved test width"));
        }
        if isolated.len() != options.createdb_cases.len() {
            return Err(bad_state("each CREATEDB case must be declared once"));
        }
        let borrowers = Borrowers::new(&queue.store, maintenance);
        let server =
            server::ensure_with_isolation(db_dir, &db.server, isolated.len(), Some(borrowers))?;
        #[cfg(feature = "test-fixtures")]
        crate::test_fixture::startup_stage("admitting the database session to its queue");
        crate::gc::ended_runs(&server, borrowers);
        let (ask, grant) =
            crate::capacity::claim(&server, request.ask, options.capacity, !isolated.is_empty())?;
        request.ask = ask;
        let lease = queue.admit_independent(request, Wait::No)?;
        let (file, opened) = Self::prepare(
            (db_dir, db, options),
            &server,
            (&lease, grant),
            (worker, worker_scope),
            None,
        )?;
        Ok(Session {
            server,
            store: lease.store().clone(),
            lease: Some(lease),
            maintenance,
            file,
            opened,
        })
    }

    fn prepare(
        (db_dir, db, options): (&Path, &Database, &SessionOptions),
        server: &Server,
        (lease, grant): (&Lease, Grant),
        worker: (Option<Worker>, Option<fastgate_base::RunId>),
        within: Option<crate::target::Within>,
    ) -> fastgate_diag::Result<(RunFile, Opened)> {
        let name = ident::template_name(&template::key(db, &server.identity)?);
        crate::gc::idle_others(db_dir, &server.identity.to_string(), db.idle_stop);
        let run = crate::wire::random_hex(ident::RUN_LEN / 2)
            .map_err(|e| server::state_error(db_dir, "given a run ID", &e))?;
        let row = RunRow {
            run: run.clone(),
            database: db.name.clone(),
            project_root: db.project_root.display().to_string(),
            queue_run: lease.run().clone(),
            pid: std::process::id(),
            started_at: String::new(),
        };
        // A run that opens sessions of its own closes them before it ends, and the proof of its end
        // is kept long enough for a collection after a crash.
        if within.is_none() {
            lease.retain_tree()?;
        }
        let until = within.as_ref().map(|within| within.until);
        crate::capacity::when_free(until, || record(server, &row, grant.reserved))?;
        let (mut file, run_file) =
            match write_run_file(server, db, &name, &row, options, grant, worker) {
                Ok(written) => written,
                Err(e) => return Err(undo_record(server, &run, server.record.shards.len(), e)),
            };
        file.within = within;
        let opened = Opened {
            run,
            identity: server.identity.to_string(),
            template: name,
            built_ms: Vec::new(),
            run_file,
        };
        Ok((file, opened))
    }

    /// Prepare the databases from a process inside the run that will borrow them.
    pub fn prepare_scoped(
        file: &RunFile,
        db: &Database,
        queue: &Queue,
    ) -> fastgate_diag::Result<Prepared> {
        if !queue.owns_current_process(&file.queue_run)? {
            return Err(bad_state("database setup is outside the run's queue scope"));
        }
        #[cfg(feature = "test-fixtures")]
        crate::test_fixture::startup_stage(
            "joining the server and preparing the database template",
        );
        let server = server::join(file)?;
        let built_ms = prepare_templates(&server, db, &file.template)?;
        let pool = crate::lifecycle::pool::Worker::start(file)?;
        #[cfg(feature = "test-fixtures")]
        crate::test_fixture::startup_stage("launching the fixture command");
        Ok(Prepared {
            pool,
            _server: server,
            built_ms,
        })
    }

    /// The share that the queue gave this session.
    ///
    /// # Panics
    ///
    /// For a session inside a run, which has none of its own.
    pub fn lease(&mut self) -> &mut Lease {
        self.lease.as_mut().expect("a reserved session has a lease")
    }

    /// Make one single-schema copy per reserved slot before a worker suite starts.
    /// The run owns the leases, including any made before an error.
    pub fn worker_slots(file: &RunFile) -> fastgate_diag::Result<Vec<String>> {
        let Some(capacity) = file.capacity else {
            return Err(bad_state(
                "preparing worker slots needs a reserved test width",
            ));
        };
        if file.schemas.len() != 1 {
            return Err(bad_state("a worker slot needs exactly one template schema"));
        }
        if !crate::lease::list(&file.cases_dir)?.is_empty() {
            return Err(bad_state("preparing worker slots needs an empty run"));
        }
        (0..capacity.test_threads)
            .map(|_| {
                let copy = crate::handout::copy_in(file, None, std::process::id(), None)?;
                copy.urls
                    .into_iter()
                    .next()
                    .ok_or_else(|| bad_state("a worker copy has no schema URL"))
            })
            .collect()
    }

    /// End the run, as [`finish_run`] does, and mark the server used.
    pub fn close(mut self) -> Closed {
        let Some(lease) = self.lease.take() else {
            return self.end();
        };
        if let Err(e) = lease.release() {
            let root = self.store.root();
            return Closed::failed(*server::state_error(root, "released the run's lease", &e));
        }
        self.finish(Borrowers::new(&self.store, self.maintenance))
    }

    /// Ends a session whose caller saw every case end. It can be asked again after a failure, and
    /// then ends what the earlier call left.
    pub(crate) fn end(&self) -> Closed {
        let borrowers = Borrowers::new(&self.store, self.maintenance);
        self.finish(borrowers.returned(&self.file.queue_run))
    }

    fn finish(&self, borrowers: Borrowers<'_>) -> Closed {
        let dir = &self.server.dir;
        let parent = dir.parent().expect("a server has a home");
        let mut closed = match server::found(parent, dir, self.server.identity.as_str()) {
            Ok(server::Found::Ready(..)) => finish_run(&self.file, borrowers),
            Ok(server::Found::Degraded { available, .. }) => {
                finish_available(&self.file, borrowers, &available)
            }
            Ok(server::Found::Gone) => Closed::failed(*server::state_error(
                dir,
                "read for run cleanup",
                &std::io::ErrorKind::NotFound.into(),
            )),
            Err(e) => Closed::failed(*e),
        };
        if let Err(e) = server::touch(&self.server.dir) {
            closed.failures.push(*e);
        }
        closed
    }
}

/// Before registration succeeds there is no session to close. Release the shared lock first.
fn rollback_workers(
    server: Server,
    error: Box<fastgate_diag::Diagnostic>,
) -> Box<fastgate_diag::Diagnostic> {
    let dir = server.dir.clone();
    let record = server.record.clone();
    drop(server);
    match crate::gc::stop_workers(&dir, &record) {
        Ok(()) => error,
        Err(why) => (*error)
            .note(format!("could not stop the worker server: {why}"))
            .boxed(),
    }
}

fn prepare_templates(
    server: &Server,
    db: &Database,
    name: &str,
) -> fastgate_diag::Result<Vec<Option<u64>>> {
    let built = (0..server.record.shards.len())
        .map(|shard| template::ensure(server, shard, db, name).map(|ready| ready.built_ms))
        .collect::<fastgate_diag::Result<Vec<_>>>()?;
    crate::unused::touch(&server.dir, name)?;
    Ok(built)
}

fn bad_state(why: &str) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(&fastgate_diag::codes::db::BAD_STATE, why).boxed()
}

/// What ending a run did.
#[derive(Debug, Default)]
pub struct Closed {
    /// The copies cleaned up at the end: ones a `db copy` caller left, or a dead wrapper's.
    pub cleaned: Vec<String>,
    /// What is not done. The run's record and file stay, so `db gc` tries again.
    pub failures: Vec<fastgate_diag::Diagnostic>,
}

impl Closed {
    /// An end that `why` stopped before it cleaned up anything.
    fn failed(why: fastgate_diag::Diagnostic) -> Self {
        Self {
            cleaned: Vec::new(),
            failures: vec![why],
        }
    }
}

/// End the run of `rf`: clean up every copy it still leases, then end its record on every shard
/// and remove its run file. A copy with the run's name but no lease is not the run's to drop: it
/// is kept and reported.
pub fn finish_run(rf: &RunFile, borrowers: Borrowers<'_>) -> Closed {
    finish_available(rf, borrowers, &(0..rf.ports.len()).collect::<Vec<_>>())
}

pub(crate) fn finish_available(
    rf: &RunFile,
    borrowers: Borrowers<'_>,
    available: &[usize],
) -> Closed {
    // No copy is made from here on: a copy being made is waited for, and then cleaned up below.
    let path = crate::lifecycle::admissions(rf);
    let _closed = match crate::lock::acquire(&path, crate::lock::Mode::Exclusive) {
        Ok(held) => held,
        Err(e) => return Closed::failed(*server::state_error(&path, "locked", &e)),
    };
    if borrowers.proof(&rf.queue_run) != TreeState::Exited {
        return Closed::failed(*server::state_error(
            &rf.cases_dir,
            "cleaned up while the run's processes may still be alive",
            &std::io::Error::other("the process tree has not been verified retired"),
        ));
    }
    if let Err(e) = rf.revoke() {
        return Closed::failed(*e);
    }
    let (cleaned, mut failures) = crate::lifecycle::cleanup_all(rf, available, borrowers);
    for &shard in available {
        match unleased(rf, shard) {
            Ok(names) => failures.extend(names.into_iter().map(|n| {
                fastgate_diag::Diagnostic::error(
                    &fastgate_diag::codes::db::DROP_FAILED,
                    format!("{n} has run {}'s name but no lease, so it was kept", rf.run),
                )
            })),
            Err(e) => failures.push(*e),
        }
    }
    if failures.is_empty() {
        for &shard in available {
            let forgot = rf
                .management(shard)
                .and_then(|mut m| records::forget_run(&mut m, &rf.run));
            if let Err(e) = forgot {
                failures.push(*sql_error("end the run's record", &e));
            }
        }
    }
    if failures.is_empty()
        && let Err(e) = remove_run_file(rf).and_then(|()| borrowers.cleaned(&rf.queue_run))
    {
        failures.push(*e);
    }
    Closed { cleaned, failures }
}

fn remove_run_file(run: &RunFile) -> fastgate_diag::Result<()> {
    let path = run.closing_path();
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(server::state_error(&path, "removed", &e)),
    }
    let parent = path.parent().expect("run records have a parent directory");
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| server::state_error(parent, "flushed", &e))
}

/// The databases on `shard` named as copies of the run of `rf` that it holds no lease for.
fn unleased(rf: &RunFile, shard: usize) -> fastgate_diag::Result<Vec<String>> {
    let mut mgmt = rf
        .management(shard)
        .map_err(|e| sql_error("reach the management database", &e))?;
    let rows = mgmt
        .query(&format!(
            "SELECT datname FROM pg_database WHERE starts_with(datname, {})",
            literal(&ident::run_prefix(&rf.run))
        ))
        .map_err(|e| sql_error("list the run's copies", &e))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r[0].clone())
        .filter(|n| !crate::lifecycle::leased(rf, n))
        .collect())
}

/// Record the run on every shard before any copy is made, so every copy has a recorded owner.
fn record(server: &Server, row: &RunRow, connections: u32) -> fastgate_diag::Result<()> {
    let _held = crate::capacity::lock_admissions(&server.dir)?;
    for shard in 0..server.record.shards.len() {
        if let Err(e) = record_shard(server, shard, row, connections) {
            return Err(undo_record(server, &row.run, shard, e));
        }
    }
    Ok(())
}

fn record_shard(
    server: &Server,
    shard: usize,
    row: &RunRow,
    connections: u32,
) -> fastgate_diag::Result<()> {
    let mut mgmt = server
        .management(shard)
        .map_err(|e| sql_error("reach the management database", &e))?;
    records::check_format(&mut mgmt)
        .map_err(|e| sql_error("read the broker's record format", &e))?;
    crate::capacity::check(&mut mgmt, connections)?;
    records::reserve_run(&mut mgmt, row, connections).map_err(|e| sql_error("record the run", &e))
}

fn undo_record(
    server: &Server,
    run: &str,
    shards: usize,
    mut error: Box<fastgate_diag::Diagnostic>,
) -> Box<fastgate_diag::Diagnostic> {
    for shard in 0..shards {
        if let Err(e) = server
            .management(shard)
            .and_then(|mut m| records::forget_run(&mut m, run))
        {
            error = (*error)
                .note(format!(
                    "could not release shard {shard}'s reservation: {e}"
                ))
                .boxed();
        }
    }
    error
}
