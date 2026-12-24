//! A home of its own for each run of a live test, so two runs at once, in one checkout or by two
//! people, share nothing they write: not the servers, the run IDs, the marks nor the records.
//!
//! The parent owns the fixture's Docker containers until the child exits, including on failure.

#![allow(dead_code)]

use fastgate_base::RunId;
use fastgate_base::amount::Amount;
use fastgate_db::gc::{self, Stop};
use fastgate_db::server::Spec;
use fastgate_db::test_fixture::wait_until;
use fastgate_db::wire::{Conn, Target};
use fastgate_db::{BorrowerAction, Borrowers, Database, Session, SessionOptions};
use fastgate_queue::{Lease, Queue, Store};
use fastgate_schedule::Machine;
use fastgate_schedule::{Ask, Cap, Class, Limits, Request, Wait};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const IMAGE: &str = "postgres:19.0-alpine";

pub(crate) fn spec() -> Spec {
    Spec {
        image: IMAGE.into(),
        initdb_args: vec!["--no-data-checksums".into()],
        settings: vec![],
        container_named: false,
        shards: 1,
        max_connections: 50,
        memory: "512m".into(),
        tmpfs: "256m".into(),
    }
}

pub(crate) fn me() -> String {
    std::env::current_exe().expect("exe").display().to_string()
}

fn helper_words(test: &str) -> [&str; 4] {
    [test, "--exact", "--ignored", "--nocapture"]
}

pub(crate) fn helper_args(test: &str) -> [OsString; 4] {
    helper_words(test).map(OsString::from)
}

pub(crate) fn helper_command(test: &str) -> Vec<String> {
    std::iter::once(me())
        .chain(helper_words(test).map(str::to_owned))
        .collect()
}

/// The enclosing CTL job owns the test binary, not the private fixture queue.
/// Enter the same explicit fixture mode as the CLI integration tests before admitting children.
pub(crate) fn in_fixture_queue(case: &str) -> bool {
    const CHILD: &str = "FG_DB_INTEGRATION_CASE";
    if std::env::var(CHILD).as_deref() == Ok(case) {
        return true;
    }
    let fixture = fastgate_db::test_fixture::Fixture::new()
        .unwrap_or_else(|e| panic!("could not run the database fixture: {e}"));
    let runtime = fixture.path().join("runtime");
    std::fs::create_dir(&runtime).expect("fixture runtime");
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([case, "--exact", "--nocapture"])
        .env(CHILD, case)
        .env(TEST_HOME, fixture.path())
        .env(TEST_LABEL, fixture.label())
        .env(fastgate_base::env::PRIVATE_QUEUE_ENV, runtime)
        .status()
        .expect("private fixture process");
    drop(fixture);
    assert!(status.success(), "{case} exited {status}");
    false
}

pub(crate) struct Home {
    dir: PathBuf,
}

const TEST_HOME: &str = "FG_DB_INTEGRATION_HOME";
const TEST_LABEL: &str = "FG_DB_INTEGRATION_FIXTURE_LABEL";

pub(crate) fn fixture_label() -> String {
    std::env::var(TEST_LABEL).expect("the parent owns the Docker fixture")
}

impl Home {
    pub(crate) fn new(test: &str) -> Home {
        let dir = PathBuf::from(std::env::var_os(TEST_HOME).expect("the parent owns the home"))
            .join(test);
        std::fs::create_dir(&dir).expect("the fixture home");
        Home { dir }
    }

    pub(crate) fn db_dir(&self) -> PathBuf {
        self.dir.join("db")
    }

    /// A new, empty folder in this home, for one scenario's marks.
    pub(crate) fn marks(&self) -> PathBuf {
        tempfile::Builder::new()
            .prefix("marks-")
            .tempdir_in(&self.dir)
            .expect("marks")
            .keep()
    }
}

pub(crate) fn queue_store(db_dir: &Path) -> Store {
    Store::at(&db_dir.parent().expect("home").join("queue")).expect("local fixture queue")
}

pub(crate) fn maintain_borrower(
    store: &Store,
    action: BorrowerAction<'_>,
) -> fastgate_diag::Result<()> {
    match action {
        BorrowerAction::Prepare(run) => store.settle_retained_tree(run).map(|_| ()),
        BorrowerAction::Cleaned(run) => store.acknowledge_tree(run),
    }
}

pub(crate) fn borrowers(store: &Store) -> Borrowers<'_> {
    Borrowers::new(store, maintain_borrower)
}

pub(crate) fn collect(db_dir: &Path, stop: Stop) -> fastgate_diag::Result<gc::Report> {
    gc::collect(db_dir, Some(borrowers(&queue_store(db_dir))), stop)
}

pub(crate) fn request(root: &Path) -> Request {
    Request {
        run: RunId::generate(),
        project: "db-fixture".into(),
        worktree: root.to_owned(),
        target: "database".into(),
        class: Class::Suite,
        cap: Cap::default(),
        expected_ms: None,
        pace: None,
        builds: None,
        checkout_cap: Cap::default(),
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 64 << 20,
            slots: Default::default(),
            shared_memory: Default::default(),
            locks: Default::default(),
            alone: false,
            grow: None,
            no_loan: false,
        },
    }
}

pub(crate) fn queue(db_dir: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        disk_floor: Amount::Count(0),
        memory_floor: Amount::Count(1 << 30),
        starve_after: Duration::from_secs(600),
        lends: false,
    };
    let mut queue = Queue::new(queue_store(db_dir), limits);
    queue.probe = fastgate_queue::Probe::Fixed(Machine::fixed(8, 16 << 30, 16 << 30));
    queue
}

pub(crate) fn admit(db_dir: &Path, root: &Path) -> Lease {
    admit_width(db_dir, root, 1)
}

/// A lease of `threads` test threads, as a run on a machine of that many gets.
pub(crate) fn admit_width(db_dir: &Path, root: &Path, threads: u32) -> Lease {
    let mut request = request(root);
    (request.ask.threads_min, request.ask.threads_max) = (threads, threads);
    queue(db_dir)
        .admit(
            request,
            Wait::Until(Instant::now() + Duration::from_secs(600)),
            &mut |_| {},
        )
        .expect("fixture lease")
}

pub(crate) fn open(db_dir: &Path, db: &Database) -> fastgate_diag::Result<Session> {
    open_with(db_dir, db, &SessionOptions::default())
}

pub(crate) fn open_with(
    db_dir: &Path,
    db: &Database,
    options: &SessionOptions,
) -> fastgate_diag::Result<Session> {
    Session::open_with(
        db_dir,
        db,
        options,
        &queue(db_dir),
        request(&db.project_root),
        maintain_borrower,
    )
}

/// A connection from a `postgresql://user:password@host:port/database` URL, as the broker writes
/// them; a query string is not read.
pub(crate) fn connect(url: &str) -> Conn {
    try_connect(url).expect("connects")
}

/// [`connect`], with the server's refusal as an error.
pub(crate) fn try_connect(url: &str) -> Result<Conn, fastgate_db::wire::PgError> {
    Conn::connect(&target_of(url))
}

/// A connection from `url` as a project's own tool opens it, such as a migration that signs in
/// with the superuser's URL: it takes none of the broker's places.
pub(crate) fn connect_as_project(url: &str) -> Conn {
    Conn::connect_as_project(&target_of(url)).expect("connects")
}

fn target_of(url: &str) -> Target {
    let rest = url.strip_prefix("postgresql://").expect("a URL");
    let rest = rest.split_once('?').map_or(rest, |(r, _)| r);
    let (auth, rest) = rest.split_once('@').expect("auth");
    let (user, password) = auth.split_once(':').expect("password");
    let (hostport, database) = rest.split_once('/').expect("database");
    let (host, port) = hostport.split_once(':').expect("port");
    Target {
        host: host.into(),
        port: port.parse().expect("port"),
        user: user.into(),
        password: Some(password.into()),
        database: database.into(),
        timeout: Duration::from_secs(10),
        until: None,
    }
}

/// Wait for a process on the other side of a fixture barrier to publish its marker.
pub(crate) fn wait_for(path: &Path) {
    wait_until(
        || path.is_file().then_some(()),
        || {
            format!(
                "could not run the database fixture while waiting for {}",
                path.display()
            )
        },
    );
}

pub(crate) fn hold_case(marks: &Path) {
    if marks.join("hold").is_file() {
        let pending = marks.join("running.tmp");
        std::fs::write(&pending, std::process::id().to_string()).expect("record the child");
        std::fs::rename(pending, marks.join("running")).expect("publish the running child");
        wait_for(&marks.join("release"));
    }
}

const WRAP_RUN_FILE: &str = "FG_DB_WRAP_RUN_FILE";
const WRAP_ARGV: &str = "FG_DB_WRAP_ARGV";
const WRAP_REPORT: &str = "FG_DB_WRAP_REPORT";

/// How one case ended under the wrapper, as the wrapper's own process reported it.
#[derive(Debug)]
pub(crate) struct Wrapped {
    /// The wrapper's exit, which passes on the case's.
    pub status: std::process::ExitStatus,
    pub record: Record,
    /// The causes of the wrapper's warnings, such as a cleanup that failed.
    pub warnings: Vec<String>,
}

/// The parts of a case record the scenarios read.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct Record {
    pub attempt: String,
    pub case: Option<String>,
    pub copy: String,
    pub copy_ms: u64,
    pub child_ms: u64,
    #[serde(default)]
    pub drop_deferred: bool,
    pub status: String,
    pub cleanup: Option<String>,
}

#[derive(serde::Deserialize)]
struct Report {
    record: Option<Record>,
    #[serde(default)]
    warnings: Vec<String>,
    error: Option<String>,
    #[serde(default)]
    message: String,
}

/// The wrapper's diagnostic: its code, and its whole message for a failing assertion to show.
#[derive(Debug)]
pub(crate) struct WrapError {
    pub code: String,
    pub message: String,
}

/// Wraps `program args` as one case of the run whose file is `run_file`, as `fastgate wrap-db`
/// does: in a process of its own that supervises the case's descendants. An error is the code of
/// the wrapper's diagnostic, with its message.
pub(crate) fn wrap(
    run_file: &Path,
    program: &OsString,
    args: &[OsString],
) -> Result<Wrapped, WrapError> {
    let report = tempfile::NamedTempFile::new().expect("the wrapper's report");
    let argv: Vec<&str> = std::iter::once(program)
        .chain(args)
        .map(|word| word.to_str().expect("a UTF-8 argument"))
        .collect();
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["common::wrapper", "--exact", "--ignored", "--nocapture"])
        .env(WRAP_RUN_FILE, run_file)
        .env(WRAP_ARGV, serde_json::to_string(&argv).expect("argv"))
        .env(WRAP_REPORT, report.path())
        .status()
        .expect("the wrapper starts");
    let text = std::fs::read(report.path()).expect("the wrapper reported");
    let report: Report = serde_json::from_slice(&text)
        .unwrap_or_else(|e| panic!("the wrapper's report does not read ({e}), exit {status}"));
    if let Some(code) = report.error {
        return Err(WrapError {
            code,
            message: report.message,
        });
    }
    Ok(Wrapped {
        status,
        record: report.record.expect("a record"),
        warnings: report.warnings,
    })
}

#[test]
#[ignore = "run by common::wrap as the case wrapper"]
fn wrapper() {
    let Some(report) = std::env::var_os(WRAP_REPORT) else {
        return;
    };
    let run_file = PathBuf::from(std::env::var_os(WRAP_RUN_FILE).expect("run file"));
    let argv: Vec<OsString> =
        serde_json::from_str::<Vec<String>>(&std::env::var(WRAP_ARGV).expect("argv"))
            .expect("argv")
            .into_iter()
            .map(OsString::from)
            .collect();
    let (program, args) = argv.split_first().expect("a program");
    let (text, code) = match fastgate_db::wrap::wrap_scoped(&run_file, program, args) {
        Ok(ended) => (
            serde_json::json!({
                "record": ended.record,
                "warnings": ended.warnings.iter().map(|w| &w.cause).collect::<Vec<_>>(),
            }),
            i32::from(fastgate_db::child::shell_code(&ended.status)),
        ),
        Err(e) => (
            serde_json::json!({ "error": e.code.id, "message": e.to_string() }),
            3,
        ),
    };
    std::fs::write(report, text.to_string()).expect("write the report");
    std::process::exit(code);
}
