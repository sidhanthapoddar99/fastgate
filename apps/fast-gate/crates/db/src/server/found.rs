//! Whether a recorded server is there: its containers as Docker runs them, and the server letting
//! the broker in.

use super::{Record, Shard, home_tag, management, read_password, read_record};
use crate::{docker, wire};
use fast_gate_diag::{Diagnostic, codes::db as code};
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
pub fn found(db_dir: &Path, dir: &Path, identity: &str) -> fast_gate_diag::Result<Found> {
    let Some(record) = read_record(dir)? else {
        return Ok(Found::Gone);
    };
    if record.identity != identity {
        return Err(Box::new(Diagnostic::error(
            &code::BAD_STATE,
            format!(
                "{} records server {}, not {identity}",
                dir.join("server.json").display(),
                record.identity
            ),
        )));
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
    for &index in &available {
        answers(&record.shards[index], &password)?;
    }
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
/// a busy server. A full server is [`code::SERVER_FULL`].
fn answers(shard: &Shard, password: &str) -> fast_gate_diag::Result<()> {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let e = match management(shard.port, password) {
            Ok(mut c) => {
                return crate::records::check_format(&mut c).map_err(|e| {
                    Box::new(Diagnostic::error(
                        &code::BAD_STATE,
                        format!(
                            "{}: {e}, so this fast-gate leaves the server alone",
                            shard.container
                        ),
                    ))
                });
            }
            Err(e) => e,
        };
        if matches!(&e, wire::PgError::Server { code, .. } if code == "53300") {
            return Err(Box::new(Diagnostic::error(
                &code::SERVER_FULL,
                format!("{} has no free connection: {e}", shard.container),
            )));
        }
        let refused = matches!(&e, wire::PgError::Auth(_) | wire::PgError::Protocol(_))
            || matches!(&e, wire::PgError::Server { code, .. } if code.starts_with("28"));
        if refused || Instant::now() > deadline {
            return Err(Box::new(
                Diagnostic::error(
                    &code::SERVER_NOT_READY,
                    format!(
                        "{} on 127.0.0.1:{} runs, but did not let the broker in",
                        shard.container, shard.port
                    ),
                )
                .note(format!("last answer: {e}")),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
