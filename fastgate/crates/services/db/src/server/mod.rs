//! One shared test server per identity: started on demand under an exclusive lock, used under a
//! shared one, and recorded in the home's `db/<identity>/` folder.
//!
//! The folder holds `server.json` (the containers and their ports), `password` (mode 600), `lock`
//! and `used`, whose time is the server's last use, so garbage collection can stop an idle server.

pub(crate) mod admin;
mod files;
mod found;
mod image;
mod network;
mod start;

use files::{RECORD_FORMAT, write_private};
pub(crate) use files::{has_run_files, run_paths};
pub use files::{read_password, read_record, sql_error, state_error, touch};
pub use found::{Found, found};
pub use image::{keep_version, version};
use start::start;

use crate::docker;
use crate::ident::{self, Identity};
use crate::lock::{self, Held, Mode};
use crate::owners::{Coming, Hand, Hold, Holder};
use crate::wire::{Conn, Target};
use fastgate_diag::{Diagnostic, codes::db as code};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The settings the broker adds after the project's: a test server keeps nothing worth a flush.
const SPEED_SETTINGS: [&str; 3] = [
    "fsync=off",
    "synchronous_commit=off",
    "full_page_writes=off",
];

/// The user the broker signs in as. The image makes it the server's superuser.
pub const USER: &str = "fastgate";

/// What a server is: the project's database table, resolved, with the machine's sizes.
#[derive(Debug, Clone)]
pub struct Spec {
    pub image: String,
    pub initdb_args: Vec<String>,
    /// The project's server settings, `name=value`, in order.
    pub settings: Vec<String>,
    /// Whether a value of the project's table names the server's container, so something reaches
    /// the server there, on PostgreSQL's own port.
    pub container_named: bool,
    pub shards: u16,
    pub max_connections: u32,
    pub memory: String,
    pub tmpfs: String,
}

impl Spec {
    /// Every setting the server starts with: the language of its messages, which the project's may
    /// change, then the project's, then the broker's own, then the connection limit. A later `-c`
    /// wins, so the broker's come last.
    pub fn all_settings(&self) -> Vec<String> {
        // English messages, unless the project chose a language: a refusal in the log then says
        // whose limit it met. Each log line shows its time, SQLSTATE and role, so a failed case's
        // refused connection is found by its own copy's role.
        // The rooms of the cases leave out what the broker needs, so the server keeps nothing back
        // for superusers, unless the project says so.
        let mut all = vec![
            "lc_messages=C".to_owned(),
            "superuser_reserved_connections=0".to_owned(),
        ];
        all.extend(self.settings.iter().cloned());
        all.extend(SPEED_SETTINGS.iter().map(|s| s.to_string()));
        all.push(format!("log_line_prefix={}", crate::refusals::LOG_PREFIX));
        all.push(format!("max_connections={}", self.max_connections));
        all
    }

    /// The container layout: shards and the caps of each. A change makes another server, never a
    /// silent reuse of one with other caps, and never a replacement of a server another checkout uses.
    pub fn layout(&self) -> Vec<String> {
        let mut layout = vec![
            format!("records={}", crate::records::FORMAT),
            "database-acl=3".into(),
            format!("case-parameters={}", crate::roles::CASE_PARAMETERS),
            format!("builder={}", crate::roles::BUILDER),
            format!("shards={}", self.shards),
            format!("memory={}", self.memory),
            format!("tmpfs={}", self.tmpfs),
        ];
        if self.may_share_network() {
            layout.push("network=machine".into());
        }
        layout
    }
}

/// One shard's container, as recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shard {
    pub container: String,
    pub container_id: String,
    pub port: u16,
}

/// `server.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub format: u32,
    pub identity: String,
    pub image: String,
    pub image_id: String,
    pub settings: Vec<String>,
    pub shards: Vec<Shard>,
    /// Made for one funded run alone, which no other run joins, so it is removed whole once that
    /// run has ended. A record that does not say so is a server others may share.
    #[serde(default)]
    pub dedicated: bool,
}

/// Whether the server in `dir` was made for one run alone. A record that cannot be read says no.
pub(crate) fn dedicated(dir: &Path) -> bool {
    read_record(dir)
        .ok()
        .flatten()
        .is_some_and(|record| record.dedicated)
}

/// A server in use: its record and password, and the shared lock that keeps it running.
pub struct Server {
    pub dir: PathBuf,
    pub identity: Identity,
    pub record: Record,
    pub password: String,
    /// This process's hold on the server, from its join on, which keeps the server from stopping
    /// itself. In a mutex, so a server is shared between threads as before.
    holder: std::sync::Mutex<Option<crate::owners::Holder>>,
    _lock: Held,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("identity", &self.identity)
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

impl Server {
    /// A connection to the management database of shard `index`, as the broker.
    pub fn management(&self, index: usize) -> Result<Conn, crate::wire::PgError> {
        management(self.record.shards[index].port, &self.password)
    }

    /// As [`Server::management`], for a target whose wait for the broker's place ends at `until`.
    pub(crate) fn management_until(
        &self,
        index: usize,
        until: Option<std::time::Instant>,
    ) -> Result<Conn, crate::wire::PgError> {
        let mut target = self.target(index, ident::MANAGEMENT_DB);
        target.until = until;
        Conn::connect(&target)
    }

    /// How to reach shard `index` as the broker, in `database`.
    pub fn target(&self, index: usize, database: &str) -> Target {
        target(self.record.shards[index].port, &self.password, database)
    }
}

/// The sign-in, as the broker, to `database` on the shard on `port`.
pub fn target(port: u16, password: &str, database: &str) -> Target {
    Target {
        host: "127.0.0.1".into(),
        port,
        user: USER.into(),
        password: Some(password.into()),
        database: database.into(),
        timeout: Duration::from_secs(30),
        until: None,
    }
}

/// A connection to the management database of the shard on `port`, as the broker.
pub fn management(port: u16, password: &str) -> Result<Conn, crate::wire::PgError> {
    Conn::connect(&target(port, password, ident::MANAGEMENT_DB))
}

/// A short tag of the home's path, so two homes on one machine name their containers apart.
pub fn home_tag(db_dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    fastgate_base::hex::encode(Sha256::digest(db_dir.as_os_str().as_encoded_bytes()))[..8]
        .to_owned()
}

/// How long a run waits for the exclusive lock to start or replace a server, which other runs hold
/// shared while they use it.
const EXCLUSIVE_WAIT: Duration = Duration::from_secs(600);

/// Hold the server again inside the admitted command. A dead starter cannot release this lock.
pub(crate) fn join(file: &crate::RunFile) -> fastgate_diag::Result<Server> {
    let dir = file
        .cases_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| {
            Diagnostic::error(&code::BAD_STATE, "the database run has no server folder").boxed()
        })?;
    let identity = Identity::parse(&file.identity).ok_or_else(|| {
        Diagnostic::error(
            &code::BAD_STATE,
            "the database run has an invalid server identity",
        )
        .boxed()
    })?;
    let held = lock::acquire(&dir.join("lock"), Mode::Shared)
        .map_err(|e| state_error(dir, "locked", &e))?;
    let home = dir.parent().expect("a recorded server has a home");
    match found(home, dir, identity.as_str())? {
        Found::Ready(record, password)
            if file
                .ports
                .iter()
                .copied()
                .eq(record.shards.iter().map(|shard| shard.port)) =>
        {
            // The command holds the server itself, so the server outlives a starter that died.
            match Holder::take((dir, &record, &password), Hand::Admitted, || Ok(()))? {
                Hold::Held(holder) => Ok(Server::new(
                    dir.to_owned(),
                    identity,
                    (record, password, holder),
                    held,
                )),
                Hold::Retiring(_) => Err(held_degraded(&identity)),
            }
        }
        _ => Err(held_degraded(&identity)),
    }
}

/// The server for `spec`, running and held shared, started first when it is not.
///
/// A run that finds no server takes the lock exclusively to start one. While others hold it shared
/// it cannot, so it looks again under a shared lock every round: a server another run started in the
/// meantime is joined, not waited out.
pub fn ensure(db_dir: &Path, spec: &Spec) -> fastgate_diag::Result<Server> {
    let coming = Coming {
        idle: crate::owners::DEFAULT_IDLE,
        case: None,
        until: None,
        full: None,
    };
    ensure_with_isolation(db_dir, spec, coming, 0, None)
}

/// The identity of the server that `spec` describes, `isolated` of whose shards each host one case,
/// when the image's content is `image_id`.
pub(crate) fn identity(spec: &Spec, image_id: &str, isolated: usize) -> Identity {
    let mut layout = spec.layout();
    layout.push(format!("isolated-shards={isolated}"));
    Identity::new(image_id, &spec.initdb_args, &spec.all_settings(), &layout)
}

/// Extra shards each host one cluster-wide CREATEDB case. Their layout has a distinct identity.
pub(crate) fn ensure_with_isolation(
    db_dir: &Path,
    shared_spec: &Spec,
    coming: Coming<'_>,
    isolated: usize,
    queue: Option<crate::Borrowers<'_>>,
) -> fastgate_diag::Result<Server> {
    let mut spec = shared_spec.clone();
    spec.shards = u16::try_from(isolated)
        .ok()
        .and_then(|n| spec.shards.checked_add(n))
        .ok_or_else(|| {
            Diagnostic::error(&code::BAD_STATE, "too many isolated database shards").boxed()
        })?;
    #[cfg(feature = "test-fixtures")]
    crate::test_fixture::startup_stage("resolving the Docker image");
    let image_id = docker::image_id(&spec.image)?;
    // Dedicated worker fleets are never joined by standalone CREATEDB sessions.
    let identity = if queue.and_then(|q| q.funding).is_some() {
        let mut layout = spec.layout();
        layout.push(format!("dedicated-workers={isolated}"));
        Identity::new(&image_id, &spec.initdb_args, &spec.all_settings(), &layout)
    } else {
        identity(&spec, &image_id, isolated)
    };
    #[cfg(feature = "test-fixtures")]
    crate::test_fixture::startup_stage("finding or locking the test server");
    ensure_running(db_dir, (&spec, coming), identity, &image_id, queue)
}

fn ensure_running(
    db_dir: &Path,
    (spec, coming): (&Spec, Coming<'_>),
    identity: Identity,
    image_id: &str,
    queue: Option<crate::Borrowers<'_>>,
) -> fastgate_diag::Result<Server> {
    let dir = db_dir.join(identity.as_str());
    std::fs::create_dir_all(&dir).map_err(|e| state_error(&dir, "created", &e))?;
    let lock_path = dir.join("lock");
    let deadline = Instant::now() + EXCLUSIVE_WAIT;
    let mut started = false;
    let mut said = false;
    loop {
        let shared = lock::acquire(&lock_path, Mode::Shared)
            .map_err(|e| state_error(&lock_path, "locked", &e))?;
        let degraded = match found(db_dir, &dir, identity.as_str())? {
            Found::Ready(record, password) => {
                if !started && queue.and_then(|q| q.funding).is_some() {
                    return Err(Diagnostic::error(
                        &code::SERVER_FULL,
                        "another controller holds the private servers",
                    )
                    .boxed());
                }
                let mut server = Server::new(
                    dir.clone(),
                    identity.clone(),
                    (record, password, None),
                    shared,
                );
                // The room of a run that ended without a word comes back first, or a server full
                // of them would never have room for this hold.
                if let Some(queue) = queue {
                    crate::gc::ended_runs(&server, queue);
                }
                let at = (&*dir, &server.record, &*server.password);
                let full = || coming.full.map_or(Ok(()), |full| full(&server));
                match Holder::take(at, Hand::Coming(coming), full)? {
                    Hold::Held(holder) => server.holder = std::sync::Mutex::new(holder),
                    Hold::Retiring(containers) => {
                        // Those shards stopped themselves as this run came: wait for them alone
                        // to go, then look again, so the next round starts the server again.
                        drop(server);
                        for id in &containers {
                            docker::wait_stopped(id, found::STOP_WAIT);
                        }
                        continue;
                    }
                }
                touch(&dir)?;
                return Ok(server);
            }
            Found::Gone => false,
            Found::Degraded { .. } => true,
        };
        drop(shared);
        if started {
            return Err(Diagnostic::error(
                &code::SERVER_NOT_READY,
                format!("the test server {identity} stopped right after it started"),
            )
            .boxed());
        }
        match start_if_free(
            db_dir,
            &dir,
            &identity,
            image_id,
            (spec, coming.idle),
            queue,
        )? {
            Some(s) => started = s,
            None if degraded => return Err(held_degraded(&identity)),
            None => still_waiting(&identity, deadline, &mut said)?,
        }
    }
}

/// Start the server under the exclusive lock, when the lock is free and the server still gone.
/// `None` while other runs hold the lock; otherwise whether this run started it.
fn start_if_free(
    db_dir: &Path,
    dir: &Path,
    identity: &Identity,
    image_id: &str,
    (spec, idle): (&Spec, Duration),
    queue: Option<crate::Borrowers<'_>>,
) -> fastgate_diag::Result<Option<bool>> {
    let lock_path = dir.join("lock");
    let Some(exclusive) = lock::try_acquire(&lock_path, Mode::Exclusive)
        .map_err(|e| state_error(&lock_path, "locked", &e))?
    else {
        return Ok(None);
    };
    let started = match found(db_dir, dir, identity.as_str())? {
        Found::Ready(..) => false,
        Found::Gone => true,
        Found::Degraded {
            record,
            password,
            available,
        } => {
            crate::gc::recover_degraded(
                dir,
                &record,
                &password,
                &available,
                queue,
                &mut Default::default(),
            )?;
            true
        }
    };
    if started {
        start(
            db_dir,
            dir,
            identity,
            image_id,
            (spec, idle),
            queue.and_then(|q| q.funding),
        )?;
    }
    // Garbage collection stops only a server idle past its limit, and `used` is touched before the
    // exclusive lock is let go, so it cannot stop this one before the shared lock is taken again.
    touch(dir)?;
    drop(exclusive);
    Ok(Some(started))
}

fn held_degraded(identity: &Identity) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::SERVER_NOT_READY,
        format!("server {identity} lost a shard and its borrowers could not yet be retired"),
    )
    .boxed()
}

/// One round of waiting for the exclusive lock, with a deadline and one line on stderr, so a run
/// that waits says why.
fn still_waiting(
    identity: &Identity,
    deadline: Instant,
    said: &mut bool,
) -> fastgate_diag::Result<()> {
    if Instant::now() > deadline {
        return Err(Diagnostic::error(
            &code::SERVER_NOT_READY,
            format!(
                "the test server {identity} is not running, and other runs held it for {} s, so it could not be started",
                EXCLUSIVE_WAIT.as_secs()
            ),
        ).boxed());
    }
    if !*said {
        eprintln!(
            "fastgate: waiting for other runs to let go of test server {identity} before it starts"
        );
        *said = true;
    }
    std::thread::sleep(Duration::from_millis(200));
    Ok(())
}

impl Server {
    fn new(
        dir: PathBuf,
        identity: Identity,
        (record, password, holder): (Record, String, Option<Holder>),
        lock: Held,
    ) -> Self {
        Self {
            dir,
            identity,
            record,
            password,
            holder: std::sync::Mutex::new(holder),
            _lock: lock,
        }
    }
}
