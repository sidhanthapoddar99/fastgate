//! Admission for sized database runs. Reserve against one shard's capacity because all active
//! copies could land on the same shard. The reservation stays in the run's record until cleanup.

use crate::lock;
use crate::runfile::RunFile;
use crate::server::{Server, sql_error};
use crate::wire::{Conn, PgError, literal};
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

/// The holds that a run of its own counts beside its rooms: its starter's and its command's. A
/// session inside a run has one, and takes it before it registers.
const OWN_HOLDS: u32 = 2;

/// What one shard has for the runs and what they have taken, in connections.
#[derive(Debug, Clone, Copy)]
struct Shares {
    /// Every connection that a process may get while the broker has all of its own open, so the
    /// server refuses no case: PostgreSQL turns a user away once all connections together, the
    /// superusers' included, reach `max_connections` less those it keeps back.
    pool: u32,
    /// Those that processes hold the server with now ([`crate::owners`]).
    held: u32,
    /// Those the runs have reserved.
    reserved: u32,
}

impl Shares {
    fn read(conn: &mut Conn) -> Result<Self, PgError> {
        let rows = conn.query(&format!(
            "SELECT greatest(0, current_setting('max_connections')::int
                      - current_setting('superuser_reserved_connections')::int
                      - COALESCE(current_setting('reserved_connections', true)::int, 0) - {own}),
                    (SELECT count(*) FROM pg_stat_activity WHERE usename = {holder}),
                    (SELECT COALESCE(sum(connections), 0) FROM fastgate_runs)",
            own = crate::server::admin::OWN_CONNECTIONS,
            holder = literal(crate::owners::HOLDER),
        ))?;
        Ok(Self {
            pool: count(&rows, 0)?,
            held: count(&rows, 1)?,
            reserved: count(&rows, 2)?,
        })
    }

    fn free(self) -> u32 {
        self.pool.saturating_sub(self.held + self.reserved)
    }
}

fn shares(conn: &mut Conn) -> fastgate_diag::Result<Shares> {
    Shares::read(conn).map_err(|e| sql_error("read the server's connection reservations", &e))
}

/// The room a hold keeps for another target's first case: half the server, so a session that opens
/// beside many others still leaves room for a large case of theirs.
fn others_case(pool: u32) -> u32 {
    (pool.saturating_sub(1) / 2).saturating_sub(1)
}

/// How long a command's session waits for the cases that hold the server's connections now.
const ROOM_WAIT: Duration = Duration::from_secs(60);

pub(crate) struct Grant {
    pub(crate) reserved: u32,
    pub(crate) limit: u32,
    pub(crate) width: u32,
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
        })
    }

    /// The grant of a session whose cases reserve their own connections as they start, so it
    /// reserves none. Each case gets the `per_case` the database declares, whatever the run's
    /// width, so a case passes or fails the same on every machine; a server with too few runs
    /// fewer cases at once.
    pub(crate) fn per_case(per_case: u32) -> Self {
        Self {
            reserved: 0,
            limit: per_case,
            width: u32::MAX,
        }
    }
}

/// A case of `per_case` connections fits beside its session's hold and its broker's connection on
/// a server whose runs can reserve `pool`. No case ending makes room on a server that is too small,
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
             room for {room} beside the target's own and the broker's"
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
        let mut conn = server
            .management(shard)
            .map_err(|e| sql_error("read a shard's available connections", &e))?;
        let available = shares(&mut conn)?.pool;
        pool = pool.min(available);
    }
    Ok(pool)
}

/// [`when_free`] for a process that has no session yet, until `until` or for a minute.
pub(crate) fn when_free_by<T>(
    until: Option<Instant>,
    take: impl FnMut() -> fastgate_diag::Result<T>,
) -> fastgate_diag::Result<T> {
    wait_for_room(until, take, fastgate_exec::process::owned::stopping)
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
/// reserve theirs. Any other session holds the room of its cases already. The room of the copy
/// `room` pays for this connection too from here on, which so leaves the broker's place.
pub(crate) fn take(rf: &RunFile, conn: &mut Conn, room: Option<&str>) -> fastgate_diag::Result<()> {
    if let Some(name) = room {
        conn.name_after(name)
            .map_err(|e| sql_error("name a connection after its copy", &e))?;
    }
    if per_case(rf) {
        let case = rf.connection_limit + 1;
        let _held = lock_admissions(&rf.server_dir())?;
        check(conn, case)?;
        crate::records::add_connections(conn, &rf.run, i64::from(case))
            .map_err(|e| sql_error("reserve the case's connections", &e))?;
    }
    if room.is_some() {
        conn.leave_place();
    }
    Ok(())
}

/// Ends a connection of the broker's before all of a case's room goes to someone else, if that
/// room is what pays for it.
pub(crate) fn leave_room(conn: Conn) -> fastgate_diag::Result<()> {
    match conn.holds_place() {
        true => Ok(()),
        false => conn.end(),
    }
    .map_err(|e| sql_error("end a connection of the case's room", &e))
}

/// Readies `conn`, which dropped the copy `room`, for the end of the case's room, before the lease
/// goes: what fails here can be asked again. No other connection of the broker's may be left in the
/// room. Where the case reserved the room itself, the next one can use it at once, so the
/// connection holds one of the broker's places from here on, and comes back to [`give_back`] the
/// room. A session that reserved for its whole run hands the room on with the lease, so the
/// connection leaves it here.
pub(crate) fn before_return(
    rf: &RunFile,
    mut conn: Conn,
    room: Option<&str>,
) -> fastgate_diag::Result<Option<Conn>> {
    if let Some(name) = room {
        crate::room::copy_left(&mut conn, name)
            .map_err(|e| sql_error("return the case's connections", &e))?;
    }
    if !per_case(rf) {
        return leave_room(conn).map(|()| None);
    }
    conn.take_place()
        .map_err(|e| sql_error("take a place to return the case's connections", &e))?;
    Ok(Some(conn))
}

/// Returns what [`take`] reserved, once the case's copy and its lease are gone, on the connection
/// that [`before_return`] gave back, if any. The room goes back once: a reply lost after the server
/// took it may mean it went back already, and a second return would give away a sibling's room. So
/// a failure strands the session, and the end of its run removes what it still holds.
pub(crate) fn give_back(rf: &RunFile, conn: Option<Conn>) -> fastgate_diag::Result<()> {
    let Some(mut conn) = conn else {
        return Ok(());
    };
    let room = i64::from(rf.connection_limit) + 1;
    let returned = crate::records::add_connections(&mut conn, &rf.run, -room);
    conn.end_later();
    returned.map_err(|e| {
        crate::lifecycle::strand(rf);
        sql_error("return the case's connections", &e)
    })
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
    let (rooms, limit, width) = match capacity {
        Some(c) => (c.connections()?, c.connections_per_case, c.test_threads),
        None if pool >= OWN_HOLDS + 2 => {
            // Leave room for a broker connection per case, even with no declared case width.
            let rooms = pool - OWN_HOLDS;
            let limit = (rooms - 1).min(4);
            (rooms, limit, rooms / (limit + 1))
        }
        None => {
            return Err(rejected(
                "the server needs a connection for the case and one for its broker",
            ));
        }
    };
    let whole = pool.saturating_sub(OWN_HOLDS);
    if rooms > whole {
        return Err(rejected(format!(
            "the run needs {rooms} connections per shard; the pool has {whole}"
        )));
    }
    // A raw CREATEDB run owns each of its isolated clusters until the SQL run row is retired.
    let rooms = if exclusive { whole } else { rooms };
    let identity = server.identity.as_str();
    ask = ask.connections(identity, rooms + OWN_HOLDS, pool)?;
    ask.slots
        .get_mut(&connection_pool(identity))
        .expect("the pool was added")
        .per_thread = false;
    Ok((
        ask,
        Grant {
            // The starter holds the server already; its command will.
            reserved: rooms + OWN_HOLDS - 1,
            limit,
            width,
        },
    ))
}

fn rejected(message: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::SERVER_FULL, message).boxed()
}

/// Whether `requested` more connections can be reserved. The caller locks admissions for the
/// server until it has written the reservation on every shard.
pub(crate) fn check(conn: &mut Conn, requested: u32) -> fastgate_diag::Result<()> {
    let shares = shares(conn)?;
    if requested > shares.free() {
        let Shares {
            pool,
            held,
            reserved,
        } = shares;
        return Err(rejected(format!(
            "the run needs {requested} connections per shard; of {pool}, {reserved} are reserved \
             already and {held} hold the server"
        )));
    }
    Ok(())
}

/// Whether one more process can hold the server. The caller locks admissions until it does. `case`
/// is the connections that one case of its session may hold, when its cases reserve their own.
///
/// Even when every case finishes, the holds stay until their sessions close. So this one leaves
/// room beside them for its own first case, or another session's large one, and its broker.
pub(crate) fn check_hold(conn: &mut Conn, case: Option<u32>) -> fastgate_diag::Result<()> {
    let shares = shares(conn)?;
    case.map_or(Ok(()), |case| fits(shares.pool, case))?;
    let first_case = case.unwrap_or(0).max(others_case(shares.pool));
    if shares.held + 2 + first_case > shares.pool {
        return Err(rejected(format!(
            "{} processes hold the server and leave no room for another run and its first case",
            shares.held
        )));
    }
    check(conn, 1)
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
