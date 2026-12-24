//! Another machine's rows, as an export wrote them with [`Reader::dump`], in a store that lives in
//! memory and has this build's schema. Every reader of this machine's store then reads them too,
//! so one question has one answer wherever the rows came from.
//!
//! The rows are data from elsewhere. Only the names of this build's own tables and columns reach
//! the SQL, and a value is only ever bound.

use super::{MIGRATIONS, Reader, migrate, open_error};
use fastgate_base::secret::MASK;
use rusqlite::types::Value as Cell;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::path::Path;

/// The tables that hold the kept commands and what became of them. Not the cases of their targets,
/// which are blobs, and an export leaves those out.
pub const COMMAND_TABLES: [&str; 11] = [
    "command_run",
    "command_target",
    "command_reused",
    "command_unit",
    "command_proof",
    "command_graph",
    "command_graph_alike",
    "command_step",
    "command_build",
    "command_failure",
    "failure_cause",
];

/// A store being filled.
pub struct Import {
    conn: Connection,
    /// The tables this build knows, each with its columns.
    known: BTreeMap<String, BTreeSet<String>>,
    unknown: BTreeSet<String>,
}

impl Import {
    pub fn new() -> fastgate_diag::Result<Self> {
        let place = Path::new("the store in memory");
        let mut conn = Connection::open_in_memory().map_err(|e| open_error(place, &e))?;
        migrate::migrate(&mut conn, place, MIGRATIONS)?;
        let known = columns(&conn).map_err(|e| open_error(place, &e))?;
        // The rows of one file come before those they belong to, and all of them or none are read.
        (conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN;"))
            .map_err(|e| open_error(place, &e))?;
        Ok(Self {
            conn,
            known,
            unknown: BTreeSet::new(),
        })
    }

    /// Whether this build has a table of this name. One it lacks is named among the skipped ones.
    pub fn knows(&mut self, table: &str) -> bool {
        let known = self.known.contains_key(table);
        if !known {
            self.unknown.insert(table.to_owned());
        }
        known
    }

    /// Reads a table's rows, one JSON object a line. A column the rows lack is unknown, and one
    /// this build lacks is skipped and named.
    pub fn rows(&mut self, table: &str, lines: impl BufRead) -> Result<(), String> {
        if !self.knows(table) {
            return Ok(());
        }
        for (at, line) in lines.lines().enumerate() {
            let failed = |why: String| {
                format!(
                    "row {} of the table {table} could not be read: {why}",
                    at + 1
                )
            };
            let line = line.map_err(|e| failed(e.to_string()))?;
            let row = serde_json::from_str(&line).map_err(|e| failed(e.to_string()))?;
            self.row(table, row).map_err(failed)?;
        }
        Ok(())
    }

    fn row(&mut self, table: &str, row: Map<String, Value>) -> Result<(), String> {
        // An export before 0.7.1 masked the key that ties a failure to its cause, so nobody can
        // tell which failure had this one.
        if table == "failure_cause" && row.get("cause_key").is_some_and(|key| key == MASK) {
            return Ok(());
        }
        let known = &self.known[table];
        let (mut names, mut cells) = (Vec::new(), Vec::new());
        for (column, value) in row {
            if known.contains(&column) {
                cells.push(cell(value)?);
                names.push(format!("\"{column}\""));
            } else {
                self.unknown.insert(format!("{table}.{column}"));
            }
        }
        let marks = vec!["?"; names.len()].join(", ");
        let sql = format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({marks})",
            names.join(", ")
        );
        let write = self.conn.prepare_cached(&sql);
        write
            .and_then(|mut write| write.execute(params_from_iter(cells)))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The store open for reading, and the tables and columns of the rows that this build does not
    /// know, as `table` and `table.column`.
    pub fn done(self) -> fastgate_diag::Result<(Reader, Vec<String>)> {
        let path = Path::new("the store in memory");
        // An export made before short IDs has none, and a reader would work out another one than
        // its machine shows, because the export hides private words of the arguments.
        let end = "UPDATE command_run SET short_id = '' WHERE short_id IS NULL;
                   COMMIT; PRAGMA query_only = ON;";
        (self.conn.execute_batch(end)).map_err(|e| open_error(path, &e))?;
        let schema = migrate::schema(&self.conn, path)?;
        let reader = Reader {
            conn: self.conn,
            path: path.to_owned(),
            schema,
        };
        Ok((reader, self.unknown.into_iter().collect()))
    }
}

/// Each table with its columns.
fn columns(conn: &Connection) -> rusqlite::Result<BTreeMap<String, BTreeSet<String>>> {
    let mut statement = conn.prepare(
        "SELECT t.name, c.name FROM sqlite_master t, pragma_table_info(t.name) c
         WHERE t.type = 'table' AND t.name NOT LIKE 'sqlite_%'",
    )?;
    let mut rows = statement.query([])?;
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        found.entry(row.get(0)?).or_default().insert(row.get(1)?);
    }
    Ok(found)
}

fn cell(value: Value) -> Result<Cell, String> {
    Ok(match value {
        Value::Null => Cell::Null,
        Value::String(text) => Cell::Text(text),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(n), _) => Cell::Integer(n),
            (None, Some(n)) => Cell::Real(n),
            (None, None) => return Err(format!("{n} is no number a store keeps")),
        },
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => {
            return Err("a value is no text and no number".into());
        }
    })
}
