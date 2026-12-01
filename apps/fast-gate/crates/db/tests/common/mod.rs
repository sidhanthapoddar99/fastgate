//! A home of its own for each run of a live test, so two runs at once, in one checkout or by two
//! people, share nothing they write: not the servers, the run IDs, the marks nor the records.
//!
//! A home holds a lock on its `lock` file for its run's life. A home whose lock is free belongs to a
//! run that ended, perhaps killed before it could stop its servers; the next run of the same test
//! stops them and removes the home.

#![allow(dead_code)]

use fast_gate_db::gc::{self, Stop};
use fast_gate_db::wire::{Conn, Endpoint, Target};
use fast_gate_db::{Database, Session, SessionOptions};
use fast_gate_queue::machine::Machine;
use fast_gate_queue::model::Amount;
use fast_gate_queue::{
    Ask, Cap, Class, Lease, Limits, Priority, Queue, Request, RunId, Store, Wait,
};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The enclosing CTL job owns the test binary, not the private fixture queue.
/// Enter the same explicit fixture mode as the CLI integration tests before admitting children.
pub fn in_fixture_queue(case: &str) -> bool {
    const CHILD: &str = "FG_DB_INTEGRATION_CASE";
    if std::env::var(CHILD).as_deref() == Ok(case) {
        return true;
    }
    let runtime = tempfile::tempdir().expect("fixture runtime");
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([case, "--exact", "--nocapture"])
        .env(CHILD, case)
        .env(fast_gate_queue::store::PRIVATE_QUEUE_ENV, runtime.path())
        .status()
        .expect("private fixture process");
    assert!(status.success(), "{case} exited {status}");
    false
}

pub struct Home {
    dir: PathBuf,
    _lock: File,
}

impl Home {
    /// A fresh home for `test`, after cleaning up the homes its ended runs left.
    pub fn new(test: &str) -> Home {
        let parent = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join("db-live")
            .join(test);
        std::fs::create_dir_all(&parent).expect("the homes' folder");
        sweep(&parent);
        let dir = tempfile::Builder::new()
            .prefix("run-")
            .tempdir_in(&parent)
            .expect("a home")
            .keep();
        let lock = File::create(dir.join("lock")).expect("the home's lock");
        lock.lock().expect("locked");
        Home { dir, _lock: lock }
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

    /// A guard that stops this home's servers and removes it when dropped, even after a panic.
    pub fn end(&self) -> End<'_> {
        End(self)
    }
}

pub struct End<'a>(&'a Home);

impl Drop for End<'_> {
    fn drop(&mut self) {
        retire(&self.0.dir);
    }
}

/// Stop the servers of `home` and remove it. A home whose servers could not be stopped stays, for a
/// later run to try again.
fn retire(home: &Path) {
    if collect(&home.join("db"), Stop::Unheld)
        .is_ok_and(|report| report.errors.is_empty() && report.kept.is_empty())
    {
        let _ = std::fs::remove_dir_all(home);
    }
}

pub fn queue_store(db_dir: &Path) -> Store {
    Store::at(&db_dir.parent().expect("home").join("queue"))
        .and_then(Store::routed)
        .expect("local fixture queue")
}

pub fn collect(db_dir: &Path, stop: Stop) -> fast_gate_diag::Result<gc::Report> {
    gc::collect(db_dir, Some(&queue_store(db_dir)), stop)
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
        memory_floor: Amount::Count(1 << 30),
        edit_lane: 25,
        starve_after: Duration::from_secs(600),
    };
    let mut queue = Queue::new(queue_store(db_dir), limits);
    queue.probe = fast_gate_queue::Probe::Fixed(Machine::fixed(8, 16 << 30, 16 << 30));
    queue
}

pub fn admit(db_dir: &Path, root: &Path) -> Lease {
    queue(db_dir)
        .admit(request(root), Wait::yes(), &mut |_| {})
        .expect("fixture lease")
}

pub fn open(db_dir: &Path, db: &Database) -> fast_gate_diag::Result<Session> {
    open_with(db_dir, db, &SessionOptions::default())
}

pub fn open_with(
    db_dir: &Path,
    db: &Database,
    options: &SessionOptions,
) -> fast_gate_diag::Result<Session> {
    Session::open_with(
        db_dir,
        db,
        options,
        &queue(db_dir),
        request(&db.project_root),
    )
}

/// Retire every home under `parent` whose run ended. A home with no lock file yet is being made.
fn sweep(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for home in entries.flatten().map(|e| e.path()) {
        let Ok(lock) = File::open(home.join("lock")) else {
            continue;
        };
        if lock.try_lock().is_ok() {
            retire(&home);
        }
    }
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

/// Wait up to a minute for `path` to exist.
pub fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never came", path.display());
        std::thread::sleep(Duration::from_millis(50));
    }
}
