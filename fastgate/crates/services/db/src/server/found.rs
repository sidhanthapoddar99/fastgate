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

/// How long a look waits for a shard that is shutting down to be gone. PostgreSQL's fast shutdown
/// takes a second or two.
pub(super) const STOP_WAIT: Duration = Duration::from_secs(60);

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
    let Some(record) = read_record(dir)? else {
        return Ok(Found::Gone);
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
    let seen = docker::inspect_all(record.shards.iter().map(|s| &*s.container_id))?;
    let mut available = Vec::new();
    for (index, shard) in record.shards.iter().enumerate() {
        let ours = seen.get(&shard.container_id).is_some_and(|c| {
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
    let mut answered = Vec::with_capacity(available.len());
    for index in available {
        if answers(&record.shards[index], &password)? {
            answered.push(index);
        }
    }
    let available = answered;
    if available.len() == record.shards.len() {
        Ok(Found::Ready(record, password))
    } else {
        Ok(Found::Degraded {
            record,
            password,
            available,
        })
    }
}

/// Sign in to a recorded, running shard and check the broker's record format, waiting a little for
/// a busy server. A full server is [`code::SERVER_FULL`]. `false` for a shard that stopped itself:
/// its container is gone once this returns.
fn answers(shard: &Shard, password: &str) -> fastgate_diag::Result<bool> {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let e = match management(shard.port, password) {
            Ok(mut c) => {
                return crate::records::check_format(&mut c)
                    .map(|()| true)
                    .map_err(|e| {
                        Diagnostic::error(
                            &code::BAD_STATE,
                            format!(
                                "{}: {e}, so this fastgate leaves the server alone",
                                shard.container
                            ),
                        )
                        .boxed()
                    });
            }
            Err(e) => e,
        };
        // A server that stopped itself refuses new connections while it shuts down, in English,
        // because the broker starts it with `lc_messages=C`. The same code while it starts up is
        // not that.
        if matches!(&e, wire::PgError::Server { code, message }
            if code == "57P03" && message.contains("shutting down"))
        {
            docker::wait_stopped(&shard.container_id, STOP_WAIT);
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
        let error = within(soon, || answers(&shard, "p")).unwrap_err();
        assert_eq!(error.code.id, code::SERVER_FULL.id, "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "{error:?}");
        drop(held);
    }
}
