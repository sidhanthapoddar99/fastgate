//! Admission for sized database runs. Reserve against one shard's capacity because all active
//! copies could land on the same shard. The reservation stays in the run's record until cleanup.

use crate::server::{Server, sql_error};
use crate::wire::{Conn, PgError};
use fast_gate_diag::{Diagnostic, codes::db as code};
use fast_gate_queue::{Ask, connection_pool};
use serde::{Deserialize, Serialize};

/// The maximum number of simultaneous copies and connections each case can make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Capacity {
    pub test_threads: u32,
    pub connections_per_case: u32,
}

impl Capacity {
    fn connections(self) -> fast_gate_diag::Result<u32> {
        self.test_threads
            .checked_mul(self.connections_per_case.saturating_add(1))
            .filter(|total| *total > 0 && self.connections_per_case > 0)
            .ok_or_else(|| rejected("the connection reservation is empty or too large"))
    }
}

const AVAILABLE: &str = "current_setting('max_connections')::int
    - current_setting('superuser_reserved_connections')::int
    - COALESCE(current_setting('reserved_connections', true)::int, 0)";

pub(crate) struct Grant {
    pub(crate) reserved: u32,
    pub(crate) limit: u32,
    pub(crate) width: u32,
}

/// Charge against the smallest shard because all of a run's cases can use the same shard.
pub(crate) fn claim(
    server: &Server,
    mut ask: Ask,
    capacity: Option<Capacity>,
    exclusive: bool,
) -> fast_gate_diag::Result<(Ask, Grant)> {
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
        },
    ))
}

fn rejected(message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::SERVER_FULL, message))
}

/// The caller locks admissions for the server until it has written the reservation on every shard.
pub(crate) fn check(conn: &mut Conn, requested: Option<u32>) -> fast_gate_diag::Result<()> {
    let rows = conn
        .query(&format!(
            "SELECT {AVAILABLE}, COALESCE(sum(connections), 0),
                       count(*) FILTER (WHERE connections IS NULL) FROM fastgate_runs"
        ))
        .map_err(|e| crate::server::sql_error("read the server's connection reservations", &e))?;
    let [available, reserved, unreserved_runs] = counts(&rows)
        .map_err(|e| crate::server::sql_error("read the server's connection reservations", &e))?;
    match requested {
        Some(_) if unreserved_runs > 0 => Err(rejected("an active unsized run holds this server")),
        Some(n) if n > available.saturating_sub(reserved) => Err(rejected(format!(
            "the run needs {n} connections per shard; {reserved} of {available} are reserved already"
        ))),
        None if reserved > 0 => Err(rejected("an active sized run holds this server")),
        _ => Ok(()),
    }
}

fn counts(rows: &[Vec<Option<String>>]) -> Result<[u32; 3], PgError> {
    Ok([count(rows, 0)?, count(rows, 1)?, count(rows, 2)?])
}

fn count(rows: &[Vec<Option<String>>], index: usize) -> Result<u32, PgError> {
    rows.first()
        .and_then(|row| row.get(index))
        .and_then(Option::as_deref)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| PgError::Protocol("a connection reservation count is invalid".into()))
}
