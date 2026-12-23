//! Admission for sized database runs. Reserve against one shard's capacity because all active
//! copies could land on the same shard. The reservation stays in the run's record until cleanup.

use crate::lock;
use crate::runfile::RunFile;
use crate::server::{Server, sql_error};
use crate::wire::{Conn, PgError};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_schedule::{Ask, connection_pool};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, Instant};

/// The maximum number of simultaneous copies and connections each case can make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Capacity {
    pub test_threads: u32,
    pub connections_per_case: u32,
}

impl Capacity {
    fn connections(self) -> fastgate_diag::Result<u32> {
        self.test_threads
            .checked_mul(self.connections_per_case.saturating_add(1))
            .filter(|total| *total > 0 && self.connections_per_case > 0)
            .ok_or_else(|| rejected("the connection reservation is empty or too large"))
    }
}

const AVAILABLE: &str = "current_setting('max_connections')::int
    - current_setting('superuser_reserved_connections')::int
    - COALESCE(current_setting('reserved_connections', true)::int, 0)";

/// The room a registration keeps for another target's first case: half the server, so a session
/// that opens beside many others still leaves room for a large case of theirs.
fn others_case(available: u32) -> u32 {
    (available.saturating_sub(1) / 2).saturating_sub(1)
}

/// How long a command's session waits for the cases that hold the server's connections now.
const ROOM_WAIT: Duration = Duration::from_secs(60);

pub(crate) struct Grant {
    pub(crate) reserved: u32,
    pub(crate) limit: u32,
    pub(crate) width: u32,
    /// For a session whose cases reserve their own connections as they start: the connections one
    /// case may hold, which its registration keeps room for beside the broker's.
    pub(crate) case: Option<u32>,
}

impl Grant {
    /// A controller occupies every shard until cleanup, one login per shard.
    /// Keep one connection free on each for its broker.
    pub(crate) fn workers(server: &Server) -> fastgate_diag::Result<Self> {
        let reserved = pool(server)?;
        if reserved < 2 {
            return Err(rejected(
                "each shard needs a worker connection and one for its broker",
            ));
        }
        Ok(Self {
            reserved,
            limit: reserved - 1,
            width: u32::try_from(server.record.shards.len())
                .map_err(|_| rejected("too many worker shards"))?,
            case: None,
        })
    }

    /// The grant of a session whose cases reserve their own connections: its record alone. Each
    /// case gets the `per_case` the database declares, whatever the run's width, so a case passes
    /// or fails the same on every machine; a server with too few runs fewer cases at once.
    pub(crate) fn per_case(server: &Server, per_case: u32) -> fastgate_diag::Result<Self> {
        let pool = pool(server)?;
        fits(pool, per_case)?;
        Ok(Self {
            reserved: 1,
            limit: per_case,
            width: u32::MAX,
            case: Some(per_case),
        })
    }
}

/// A case of `per_case` connections fits beside its registration and its broker's connection on a
/// server whose runs can reserve `pool`. No case ending makes room on a server that is too small,
/// so this is no wait but a fault the config must fix.
fn fits(pool: u32, per_case: u32) -> fastgate_diag::Result<()> {
    if per_case.saturating_add(2) <= pool {
        return Ok(());
    }
    let room = pool.saturating_sub(2);
    Err(Diagnostic::error(
        &code::CASE_CONNECTIONS,
        format!(
            "each case may hold {per_case} database connections, but the test server leaves \
             room for {room} beside the target's registration and the broker's own"
        ),
    )
    .note(
        "lower `connections-per-case` on the `[database.<name>]`, or raise `[db] max-connections` \
         in the global config and stop the server with `fastgate db gc --stop`",
    )
    .boxed())
}

/// The connections that runs can reserve on the smallest shard.
fn pool(server: &Server) -> fastgate_diag::Result<u32> {
    if server.record.shards.is_empty() {
        return Err(rejected("the server has no shards"));
    }
    let mut pool = u32::MAX;
    for shard in 0..server.record.shards.len() {
        let available = server
            .management(shard)
            .and_then(|mut conn| {
                let rows = conn.query(&format!("SELECT {AVAILABLE}"))?;
                count(&rows, 0)
            })
            .map_err(|e| sql_error("read a shard's available connections", &e))?;
        pool = pool.min(available);
    }
    Ok(pool)
}

/// Runs `take` until the server has room for what it reserves. Room returns as cases end, so a full
/// server is an error only past the time `within` waits. A stopping run makes no further
/// reservations, and nor does a session whose copy was stranded, which no case ending frees.
pub(crate) fn when_free<T>(
    within: Option<&crate::target::Within>,
    take: impl FnMut() -> fastgate_diag::Result<T>,
) -> fastgate_diag::Result<T> {
    let stranded = || within.is_some_and(|within| within.stranded.is_set());
    let stopping = || fastgate_exec::process::owned::stopping() || stranded();
    match wait_for_room(within.map(|within| within.until), take, stopping) {
        Err(_) if stranded() => Err(crate::target::no_more_copies()),
        waited => waited,
    }
}

fn wait_for_room<T>(
    until: Option<Instant>,
    mut take: impl FnMut() -> fastgate_diag::Result<T>,
    stopping: impl Fn() -> bool,
) -> fastgate_diag::Result<T> {
    let until = until.unwrap_or_else(|| Instant::now() + ROOM_WAIT);
    while !stopping() {
        match take() {
            Err(full) if full.code.id == code::SERVER_FULL.id && Instant::now() < until => {
                if stopping() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            taken => return taken,
        }
    }
    Err(Diagnostic::error(
        &fastgate_diag::codes::run::INTERRUPTED,
        "the run stopped while waiting for test database connections",
    )
    .boxed())
}

/// Standalone sessions and worker groups already reserve their connections for the whole run.
pub(crate) fn per_case(rf: &RunFile) -> bool {
    rf.within.is_some() && rf.createdb_cases.is_empty()
}

/// Reserves one case's connections and the broker's own beside them, for a session whose cases each
/// reserve theirs. Any other session holds the room of its cases already. Where that room is this
/// connection's too, it pays for it from here on, and the connection leaves the broker's place.
pub(crate) fn take(rf: &RunFile, conn: &mut Conn, has_room: bool) -> fastgate_diag::Result<()> {
    if per_case(rf) {
        let case = rf.connection_limit + 1;
        let _held = lock_admissions(&rf.server_dir())?;
        check(conn, case, None)?;
        crate::records::add_connections(conn, &rf.run, i64::from(case))
            .map_err(|e| sql_error("reserve the case's connections", &e))?;
    }
    if has_room {
        conn.leave_place();
    }
    Ok(())
}

/// Returns what [`take`] reserved, once the case's copy is gone. The next case can use the room at
/// once, so the connection holds one of the broker's places before the room goes, until it ends.
pub(crate) fn give_back(rf: &RunFile, conn: &mut Conn) -> fastgate_diag::Result<()> {
    if !per_case(rf) {
        return Ok(());
    }
    conn.take_place()
        .map_err(|e| sql_error("take a place to return the case's connections", &e))?;
    crate::records::add_connections(conn, &rf.run, -i64::from(rf.connection_limit + 1))
        .map_err(|e| sql_error("return the case's connections", &e))
}

/// The lock that every reservation on the server at `dir` is made under.
pub(crate) fn lock_admissions(dir: &Path) -> fastgate_diag::Result<lock::Held> {
    let path = dir.join("capacity.lock");
    lock::acquire(&path, lock::Mode::Exclusive)
        .map_err(|e| crate::server::state_error(&path, "locked", &e))
}

/// Charge against the smallest shard because all of a run's cases can use the same shard.
pub(crate) fn claim(
    server: &Server,
    mut ask: Ask,
    capacity: Option<Capacity>,
    exclusive: bool,
) -> fastgate_diag::Result<(Ask, Grant)> {
    let pool = pool(server)?;
    // An undeclared width may use the whole pool, but cannot compete with another run.
    let (reserved, limit, width) = match capacity {
        Some(c) => (c.connections()?, c.connections_per_case, c.test_threads),
        None if pool >= 2 => {
            // Leave room for a broker connection per case, even with no declared case width.
            let limit = (pool - 1).min(4);
            (pool, limit, pool / (limit + 1))
        }
        None => {
            return Err(rejected(
                "the server needs a connection for the case and one for its broker",
            ));
        }
    };
    if reserved > pool {
        return Err(rejected(format!(
            "the run needs {reserved} connections per shard; the pool has {pool}"
        )));
    }
    // A raw CREATEDB run owns each of its isolated clusters until the SQL run row is retired.
    let reserved = if exclusive { pool } else { reserved };
    let identity = server.identity.as_str();
    ask = ask.connections(identity, reserved, pool)?;
    ask.slots
        .get_mut(&connection_pool(identity))
        .expect("the pool was added")
        .per_thread = false;
    Ok((
        ask,
        Grant {
            reserved,
            limit,
            width,
            case: None,
        },
    ))
}

fn rejected(message: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::SERVER_FULL, message).boxed()
}

/// The caller locks admissions for the server until it has written the reservation on every shard.
/// `first_case` is the connections one case of a registering session may hold, when its cases
/// reserve their own as they start.
pub(crate) fn check(
    conn: &mut Conn,
    requested: u32,
    first_case: Option<u32>,
) -> fastgate_diag::Result<()> {
    let rows = conn
        .query(&format!(
            "SELECT {AVAILABLE}, COALESCE(sum(connections), 0),
                       count(*) FILTER (WHERE connections IS NULL), count(*) FROM fastgate_runs"
        ))
        .map_err(|e| crate::server::sql_error("read the server's connection reservations", &e))?;
    let [available, reserved, unreserved_runs, registrations] = counts(&rows)
        .map_err(|e| crate::server::sql_error("read the server's connection reservations", &e))?;
    if unreserved_runs > 0 {
        return Err(rejected("an active unsized run holds this server"));
    }
    // Even when every case finishes, registrations stay charged until close. Leave room for this
    // session's own case, or another's large one, and its broker beside those persistent charges.
    if let Some(case) = first_case
        && registrations + 2 + case.max(others_case(available)) > available
    {
        return Err(rejected(format!(
            "{registrations} active runs leave no room for another run and its first case"
        )));
    }
    if requested > available.saturating_sub(reserved) {
        return Err(rejected(format!(
            "the run needs {requested} connections per shard; {reserved} of {available} are reserved already"
        )));
    }
    Ok(())
}

fn counts(rows: &[Vec<Option<String>>]) -> Result<[u32; 4], PgError> {
    Ok([
        count(rows, 0)?,
        count(rows, 1)?,
        count(rows, 2)?,
        count(rows, 3)?,
    ])
}

fn count(rows: &[Vec<Option<String>>], index: usize) -> Result<u32, PgError> {
    rows.first()
        .and_then(|row| row.get(index))
        .and_then(Option::as_deref)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| PgError::Protocol("a connection reservation count is invalid".into()))
}

#[test]
fn a_case_gets_its_declared_connections_or_a_fault_never_fewer() {
    assert!(fits(397, 16).is_ok());
    assert!(fits(18, 16).is_ok());
    let short = fits(17, 16).unwrap_err();
    assert_eq!(short.code.id, code::CASE_CONNECTIONS.id);
    assert!(short.cause.contains("hold 16") && short.cause.contains("room for 15"));
    assert!(short.notes[0].contains("connections-per-case"), "{short:?}");
}

#[test]
fn a_registration_keeps_room_for_its_own_case_or_half_the_server() {
    assert_eq!(others_case(397), 197);
    assert_eq!(others_case(7), 2);
    assert_eq!(others_case(1), 0);
}

#[test]
fn cancellation_prevents_a_new_database_reservation_or_retry() {
    use std::cell::Cell;
    for initially_stopping in [true, false] {
        let stop = Cell::new(initially_stopping);
        let take = || {
            assert!(
                !stop.replace(true),
                "reservation attempted after cancellation"
            );
            Err::<(), _>(rejected("busy"))
        };
        let error = wait_for_room(None, take, || stop.get()).unwrap_err();
        assert_eq!(error.code.id, fastgate_diag::codes::run::INTERRUPTED.id);
    }
}
