//! Whether a recorded server is there: its containers as Docker runs them, and the server letting
//! the broker in.

use super::{Record, Shard, home_tag, management, read_password, read_record};
use crate::{docker, wire};
use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a running server may take to answer before it counts as not ready. It is never taken
/// for a stopped one.
const ANSWER_WAIT: Duration = Duration::from_secs(10);

/// What a server folder holds, checked against Docker and the server itself.
pub enum Found {
    /// No server record.
    Gone,
    /// Every shard is the recorded container, and signed in with the recorded password.
    Ready(Record, String),
    /// Docker no longer proves all shards. Only these indexes can be reached.
    Degraded {
        record: Record,
        password: String,
        available: Vec<usize>,
    },
}

/// The server in `dir`. Its ports are reached only after Docker shows each one mapped to the
/// recorded container, so a port another server took since is never signed in to. A running server
/// that is full or slow is an error, never `Gone`, so a run never replaces a server others use.
pub fn found(db_dir: &Path, dir: &Path, identity: &str) -> fastgate_diag::Result<Found> {
    match look(db_dir, dir, identity, None)? {
        Joined::Found(found) => Ok(found),
        Joined::Retiring(_) => unreachable!("only a join reads the retiring mark"),
    }
}

/// What a run that is to use the server finds.
pub(crate) enum Joined {
    Found(Found),
    /// The server stopped itself, or is stopping: its containers are about to go.
    Retiring(Record),
}

/// As [`found`], for a run that is to use the server: each shard that answers is marked used now,
/// with the run's `idle` time, on the connection that checks it, unless it is retiring.
pub(crate) fn found_to_join(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    idle: Duration,
) -> fastgate_diag::Result<Joined> {
    look(db_dir, dir, identity, Some(idle))
}

fn look(
    db_dir: &Path,
    dir: &Path,
    identity: &str,
    join: Option<Duration>,
) -> fastgate_diag::Result<Joined> {
    let Some(record) = read_record(dir)? else {
        return Ok(Joined::Found(Found::Gone));
    };
    if record.identity != identity {
        return Err(Diagnostic::error(
            &code::BAD_STATE,
            format!(
                "{} records server {}, not {identity}",
                dir.join("server.json").display(),
                record.identity
            ),
        )
        .boxed());
    }
    let tag = home_tag(db_dir);
    let mut available = Vec::new();
    for (index, shard) in record.shards.iter().enumerate() {
        let ours = docker::inspect(&shard.container_id)?.is_some_and(|c| {
            c.running
                && c.home.as_deref() == Some(tag.as_str())
                && c.identity.as_deref() == Some(identity)
                && c.port == Some(shard.port)
        });
        if ours {
            available.push(index);
        }
    }
    let password = read_password(dir)?;
    let mut retiring = false;
    for &index in &available {
        retiring |= !answers(&record.shards[index], &password, join)?;
    }
    if retiring {
        return Ok(Joined::Retiring(record));
    }
    if available.len() == record.shards.len() {
        Ok(Joined::Found(Found::Ready(record, password)))
    } else {
        Ok(Joined::Found(Found::Degraded {
            record,
            password,
            available,
        }))
    }
}

/// The broker's record format on `shard`, which this fastgate must read.
fn check(shard: &Shard, conn: &mut crate::wire::Conn) -> fastgate_diag::Result<()> {
    crate::records::check_format(conn).map_err(|e| {
        Diagnostic::error(
            &code::BAD_STATE,
            format!(
                "{}: {e}, so this fastgate leaves the server alone",
                shard.container
            ),
        )
        .boxed()
    })
}

/// Sign in to a recorded, running shard and check the broker's record format, waiting a little for
/// a busy server. A full server is [`code::SERVER_FULL`]. With `join`, the shard is marked used for
/// a run with that idle time; `false` when it is retiring and was not.
fn answers(shard: &Shard, password: &str, join: Option<Duration>) -> fastgate_diag::Result<bool> {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let e = match management(shard.port, password) {
            Ok(mut c) => {
                check(shard, &mut c)?;
                return join.map_or(Ok(true), |idle| {
                    crate::owners::join(&mut c, idle)
                        .map_err(|e| super::sql_error("mark the test server used", &e))
                });
            }
            Err(e) => e,
        };
        // A server that stopped itself refuses new connections while it shuts down, in English,
        // because the broker starts it with `lc_messages=C`: a run that is to join it waits for it
        // to go instead. The same code while it starts up is not that.
        let shutting_down = matches!(&e, wire::PgError::Server { code, message }
            if code == "57P03" && message.contains("shutting down"));
        if shutting_down && join.is_some() {
            return Ok(false);
        }
        // A wait for the broker's place already ended at the target's deadline: the connections
        // are held, and another try would only wait past it.
        let full = matches!(&e, wire::PgError::Busy(_))
            || matches!(&e, wire::PgError::Server { code, .. } if code == "53300");
        if full {
            return Err(Diagnostic::error(
                &code::SERVER_FULL,
                format!("{} has no free connection: {e}", shard.container),
            )
            .boxed());
        }
        let refused = matches!(&e, wire::PgError::Auth(_) | wire::PgError::Protocol(_))
            || matches!(&e, wire::PgError::Server { code, .. } if code.starts_with("28"));
        if refused || Instant::now() > deadline {
            return Err(Diagnostic::error(
                &code::SERVER_NOT_READY,
                format!(
                    "{} on 127.0.0.1:{} runs, but did not let the broker in",
                    shard.container, shard.port
                ),
            )
            .note(format!("last answer: {e}"))
            .boxed());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::admin::{Traffic, take, within};

    /// A probe that finds every broker place taken until the target's deadline fails then, with
    /// the server named full, not after a wait of its own as a server that does not answer.
    #[test]
    fn a_probe_of_a_busy_server_ends_at_the_deadline_as_full() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let held = [
            take(port, Traffic::Management, None).unwrap(),
            take(port, Traffic::Management, None).unwrap(),
        ];
        let shard = Shard {
            container: "fastgate-pg-probe".into(),
            container_id: "probe".into(),
            port,
        };
        let started = Instant::now();
        let soon = Some(started + Duration::from_millis(200));
        let error = within(soon, || answers(&shard, "p", None)).unwrap_err();
        assert_eq!(error.code.id, code::SERVER_FULL.id, "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "{error:?}");
        drop(held);
    }
}
