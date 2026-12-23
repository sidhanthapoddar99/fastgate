//! Who is left in a case's room, asked of the server before the room goes to someone else.
//!
//! A room pays for the broker's connections that make and drop its copy, and each of them carries
//! the copy's name as its `application_name`. So nothing here has to remember one: the server shows
//! those that are still open, on whichever shard, also after the process that opened them died. A
//! copy's name is random and is its database's name already, so it tells nobody anything new.
//!
//! Only the broker's own role is asked for, because a project may name its connections as it likes.

use crate::wire::{Conn, PgError, literal};
use std::time::{Duration, Instant};

/// How long a room that goes back waits for the last connection in it. After that, room and lease
/// stay, for the next cleanup. The deadline of the work that returns the room ends the wait earlier.
const LIMIT: Duration = Duration::from_secs(10);
/// The pause between two looks.
const LOOK: Duration = Duration::from_millis(5);

/// Fails unless the room of the copy `name` is empty but for `conn` itself.
pub(crate) fn copy_left(conn: &mut Conn, name: &str) -> Result<(), PgError> {
    let until = until();
    let mine = format!("application_name = {}", literal(name));
    match crate::wire::sign_ins_ended(name, until) && emptied(conn, &of_broker(&mine), until)? {
        true => Ok(()),
        false => Err(stays(conn, &format!("the copy {name}"))),
    }
}

/// Fails unless the rooms of all copies of `run` are empty.
pub(crate) fn run_left(conn: &mut Conn, run: &str) -> Result<(), PgError> {
    let prefix = literal(&crate::ident::run_prefix(run));
    let its = of_broker(&format!("starts_with(application_name, {prefix})"));
    match emptied(conn, &its, until())? {
        true => Ok(()),
        false => Err(stays(conn, &format!("the run {run}"))),
    }
}

fn until() -> Instant {
    crate::server::admin::deadline().min(Instant::now() + LIMIT)
}

fn of_broker(named: &str) -> String {
    format!("usename = {} AND {named}", literal(crate::server::USER))
}

fn stays(conn: &Conn, of: &str) -> PgError {
    let port = conn.port().unwrap_or_default();
    PgError::Io(format!(
        "the test server at 127.0.0.1:{port} still holds a connection that fastgate opened for \
         {of}, so the connections reserved for it stay reserved there"
    ))
}

/// Ends every connection for which `which` holds, `conn` itself aside, and says whether the server
/// shows none of them any more, at the latest at `until`. Only the empty answer proves it: the
/// signal reports a connection that ended just before it the same way as one that it did not reach.
pub(crate) fn emptied(conn: &mut Conn, which: &str, until: Instant) -> Result<bool, PgError> {
    let ask = format!(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE pid <> pg_backend_pid() AND {which}"
    );
    while !conn.query(&ask)?.is_empty() {
        if Instant::now() >= until {
            return Ok(false);
        }
        std::thread::sleep(LOOK);
    }
    Ok(true)
}
