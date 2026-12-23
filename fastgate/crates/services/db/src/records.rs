//! The broker's own records, in the management database of each server: one row per run, written
//! before the run's first `CREATE DATABASE`, so every copy on the server has a recorded owner.
//!
//! One row per run, not per copy: a copy's name carries its run, so garbage collection finds a run's
//! copies by name in `pg_database`, and each case saves two writes.

use crate::wire::{Conn, PgError, literal};

/// The records' format. Every fastgate that shares a server reads the format first and refuses a
/// newer one, because projects pin different fastgate versions.
pub const FORMAT: i32 = 4;

/// Creates the records when absent. Safe to run again.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fastgate_format (format integer NOT NULL);
INSERT INTO fastgate_format SELECT 4 WHERE NOT EXISTS (SELECT 1 FROM fastgate_format);
CREATE TABLE IF NOT EXISTS fastgate_runs (
  run text PRIMARY KEY,
  database text NOT NULL,
  project_root text NOT NULL,
  queue_run text NOT NULL,
  pid integer NOT NULL,
  connections integer NOT NULL CHECK (connections >= 0),
  started_at timestamptz NOT NULL DEFAULT now()
);";

/// One run as recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub run: String,
    pub database: String,
    pub project_root: String,
    pub queue_run: fastgate_base::RunId,
    pub pid: u32,
    pub started_at: String,
}

/// The records' format on this server, checked against this build's.
pub fn check_format(conn: &mut Conn) -> Result<(), PgError> {
    let rows = conn.query("SELECT format FROM fastgate_format")?;
    let found: Option<i32> = rows
        .first()
        .and_then(|r| r[0].as_deref())
        .and_then(|v| v.parse().ok());
    match found {
        Some(FORMAT) => Ok(()),
        Some(f) => Err(PgError::Protocol(format!(
            "the server's broker records are format {f}; this fastgate reads format {FORMAT}"
        ))),
        None => Err(PgError::Protocol(
            "the server has no broker record format".into(),
        )),
    }
}

/// Record a run and the connections it reserves before it makes its first copy.
pub fn reserve_run(conn: &mut Conn, row: &RunRow, connections: u32) -> Result<(), PgError> {
    conn.execute(&format!(
        "INSERT INTO fastgate_runs (run, database, project_root, queue_run, pid, connections) VALUES ({}, {}, {}, {}, {}, {connections})",
        literal(&row.run),
        literal(&row.database),
        literal(&row.project_root),
        literal(row.queue_run.as_str()),
        row.pid,
    ))
}

/// Adds `connections` to what a run reserves, or takes them off when they are negative.
pub(crate) fn add_connections(conn: &mut Conn, run: &str, connections: i64) -> Result<(), PgError> {
    conn.execute(&format!(
        "UPDATE fastgate_runs SET connections = connections + {connections} WHERE run = {}",
        literal(run)
    ))
}

/// Forget a run whose copies are all gone. It fails while the server still holds a connection that
/// the run's rooms pay for, because the record is what keeps its room.
pub fn forget_run(conn: &mut Conn, run: &str) -> Result<(), PgError> {
    crate::room::run_left(conn, run)?;
    conn.execute(&format!(
        "DELETE FROM fastgate_runs WHERE run = {}",
        literal(run)
    ))
}

pub(crate) fn has_registration(
    conn: &mut Conn,
    run: &str,
    queue_run: &fastgate_base::RunId,
) -> Result<bool, PgError> {
    conn.query(&format!(
        "SELECT 1 FROM fastgate_runs WHERE run = {} AND queue_run = {}",
        literal(run),
        literal(queue_run.as_str()),
    ))
    .map(|rows| !rows.is_empty())
}

/// Every recorded run.
pub fn runs(conn: &mut Conn) -> Result<Vec<RunRow>, PgError> {
    let rows = conn.query(
        "SELECT run, database, project_root, queue_run, pid, \
         to_char(started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
         FROM fastgate_runs ORDER BY started_at",
    )?;
    rows.into_iter().map(|r| run_row(&r)).collect()
}

fn run_row(r: &[Option<String>]) -> Result<RunRow, PgError> {
    let text = |i: usize| {
        r.get(i)
            .cloned()
            .flatten()
            .ok_or_else(|| PgError::Protocol("a run record has a NULL".into()))
    };
    Ok(RunRow {
        run: text(0)?,
        database: text(1)?,
        project_root: text(2)?,
        queue_run: fastgate_base::RunId::new(&text(3)?).map_err(|d| PgError::Protocol(d.cause))?,
        pid: text(4)?
            .parse()
            .map_err(|_| PgError::Protocol("a run's pid is not a number".into()))?,
        started_at: text(5)?,
    })
}

/// One database on the server the broker made: a template or a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbRow {
    pub name: String,
    pub is_template: bool,
    pub bytes: u64,
    /// Seconds since the database was made: the age of the `PG_VERSION` file that
    /// `CREATE DATABASE` writes into its folder. `None` when the file cannot be read.
    pub age_seconds: Option<u64>,
}

/// Every database whose name the broker gives, with its size.
pub fn databases(conn: &mut Conn) -> Result<Vec<DbRow>, PgError> {
    let rows = conn.query(&format!(
        "SELECT datname, (datistemplate OR {}), pg_database_size(oid), \
         floor(extract(epoch FROM now() - \
           (pg_stat_file('base/' || oid || '/PG_VERSION', true)).modification))::bigint \
         FROM pg_database WHERE starts_with(datname, {}) OR starts_with(datname, {}) OR starts_with(datname, {}) ORDER BY datname",
        crate::template::sealed_sql(),
        literal(crate::ident::TEMPLATE_PREFIX),
        literal(crate::ident::COPY_PREFIX),
        literal(crate::ident::BUILD_PREFIX),
    ))?;
    rows.into_iter()
        .map(|r| {
            let name = r[0].clone().unwrap_or_default();
            let bytes = r[2].as_deref().and_then(|v| v.parse().ok()).unwrap_or(0);
            Ok(DbRow {
                name,
                is_template: r[1].as_deref() == Some("t"),
                bytes,
                age_seconds: r[3]
                    .as_deref()
                    .and_then(|v| v.parse::<i64>().ok())
                    .map(|a| a.max(0) as u64),
            })
        })
        .collect()
}
