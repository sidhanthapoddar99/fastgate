//! A home of its own for each run of a live test, so two runs at once, in one checkout or by two
//! people, share nothing they write: not the servers, the run IDs, the marks nor the records.
//!
//! The parent owns the fixture's Docker containers until the child exits, including on failure.

#![allow(dead_code)]

use fastgate_db::gc::{self, Stop};
use fastgate_db::test_fixture::wait_until;
use fastgate_db::wire::{Conn, Endpoint, Target};
use fastgate_db::{BorrowerAction, Borrowers, Database, Session, SessionOptions};
use fastgate_queue::machine::Machine;
use fastgate_queue::model::Amount;
use fastgate_queue::{
    Ask, Cap, Class, Lease, Limits, Priority, Queue, Request, RunId, Store, Wait,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The enclosing CTL job owns the test binary, not the private fixture queue.
/// Enter the same explicit fixture mode as the CLI integration tests before admitting children.
pub fn in_fixture_queue(case: &str) -> bool {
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
        .env(fastgate_queue::store::PRIVATE_QUEUE_ENV, runtime)
        .status()
        .expect("private fixture process");
    drop(fixture);
    assert!(status.success(), "{case} exited {status}");
    false
}

pub struct Home {
    dir: PathBuf,
}

const TEST_HOME: &str = "FG_DB_INTEGRATION_HOME";
const TEST_LABEL: &str = "FG_DB_INTEGRATION_FIXTURE_LABEL";

pub fn fixture_label() -> String {
    std::env::var(TEST_LABEL).expect("the parent owns the Docker fixture")
}

impl Home {
    pub fn new(test: &str) -> Home {
        let dir = PathBuf::from(std::env::var_os(TEST_HOME).expect("the parent owns the home"))
            .join(test);
        std::fs::create_dir(&dir).expect("the fixture home");
        Home { dir }
    }

    pub fn db_dir(&self) -> PathBuf {
        self.dir.join("db")
    }

    /// A new, empty folder in this home, for one scenario's marks.
    pub fn marks(&self) -> PathBuf {
        tempfile::Builder::new()
            .prefix("marks-")
            .tempdir_in(&self.dir)
            .expect("marks")
            .keep()
    }
}

pub fn queue_store(db_dir: &Path) -> Store {
    Store::at(&db_dir.parent().expect("home").join("queue")).expect("local fixture queue")
}

pub fn maintain_borrower(store: &Store, action: BorrowerAction<'_>) -> fastgate_diag::Result<()> {
    match action {
        BorrowerAction::Prepare(run) => store.settle_retained_tree(run).map(|_| ()),
        BorrowerAction::Cleaned(run) => store.acknowledge_tree(run),
    }
}

pub fn borrowers(store: &Store) -> Borrowers<'_> {
    Borrowers::new(store, maintain_borrower)
}

pub fn collect(db_dir: &Path, stop: Stop) -> fastgate_diag::Result<gc::Report> {
    gc::collect(db_dir, Some(borrowers(&queue_store(db_dir))), stop)
}

pub fn request(root: &Path) -> Request {
    Request {
        run: RunId::generate(),
        project: "db-fixture".into(),
        worktree: root.to_owned(),
        target: "database".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: Cap::default(),
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 64 << 20,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
    }
}

pub fn queue(db_dir: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        disk_floor: Amount::Count(0),
        sweep_all_incremental: false,
        memory_floor: Amount::Count(1 << 30),
        starve_after: Duration::from_secs(600),
    };
    let mut queue = Queue::new(queue_store(db_dir), limits);
    queue.probe = fastgate_queue::Probe::Fixed(Machine::fixed(8, 16 << 30, 16 << 30));
    queue
}

pub fn admit(db_dir: &Path, root: &Path) -> Lease {
    queue(db_dir)
        .admit(request(root), Wait::yes(), &mut |_| {})
        .expect("fixture lease")
}

pub fn open(db_dir: &Path, db: &Database) -> fastgate_diag::Result<Session> {
    open_with(db_dir, db, &SessionOptions::default())
}

pub fn open_with(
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
pub fn connect(url: &str) -> Conn {
    let rest = url.strip_prefix("postgresql://").expect("a URL");
    let rest = rest.split_once('?').map_or(rest, |(r, _)| r);
    let (auth, rest) = rest.split_once('@').expect("auth");
    let (user, password) = auth.split_once(':').expect("password");
    let (hostport, database) = rest.split_once('/').expect("database");
    let (host, port) = hostport.split_once(':').expect("port");
    Conn::connect(&Target {
        endpoint: Endpoint::Tcp {
            host: host.into(),
            port: port.parse().expect("port"),
        },
        user: user.into(),
        password: Some(password.into()),
        database: database.into(),
        timeout: Duration::from_secs(10),
    })
    .expect("connects")
}

/// Wait for a process on the other side of a fixture barrier to publish its marker.
pub fn wait_for(path: &Path) {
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

pub fn hold_case(marks: &Path) {
    if marks.join("hold").is_file() {
        let pending = marks.join("running.tmp");
        std::fs::write(&pending, std::process::id().to_string()).expect("record the child");
        std::fs::rename(pending, marks.join("running")).expect("publish the running child");
        wait_for(&marks.join("release"));
    }
}
