//! Every row of every table, as one JSON object per row, for an export a person sends to
//! fastgate's maintainers. It reads the tables the store holds now, so a new table or column
//! comes out with no change here.

use super::Reader;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value};
use std::fmt::Write;

impl Reader {
    /// Hands `each` the table's name and one row as a JSON object, table by table in name order
    /// and row by row in the order SQLite keeps them, and gives back how many rows it handed. A
    /// blob is written as hex. `each` stops the dump by returning an error.
    pub fn dump(
        &self,
        each: &mut dyn FnMut(&str, Value) -> Result<(), String>,
    ) -> Result<u64, String> {
        self.rows(each).map_err(|e| match e {
            Stop::Read(e) => format!("the store could not be read: {e}"),
            Stop::Asked(why) => why,
        })
    }

    fn rows(&self, each: &mut dyn FnMut(&str, Value) -> Result<(), String>) -> Result<u64, Stop> {
        let conn = self.connection();
        let mut tables = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )?;
        let names: Vec<String> = tables
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let mut rows = 0;
        for table in names {
            let quoted = table.replace('"', "\"\"");
            let mut read = conn.prepare(&format!("SELECT * FROM \"{quoted}\""))?;
            let columns: Vec<String> = read.column_names().map(String::from).collect();
            let mut found = read.query([])?;
            while let Some(row) = found.next()? {
                let mut object = Map::new();
                for (at, column) in columns.iter().enumerate() {
                    object.insert(column.clone(), json(row.get_ref(at)?));
                }
                each(&table, Value::Object(object)).map_err(Stop::Asked)?;
                rows += 1;
            }
        }
        Ok(rows)
    }
}

/// Why a dump ended early.
enum Stop {
    Read(rusqlite::Error),
    Asked(String),
}

impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Self::Read(e)
    }
}

fn json(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) => Value::from(n),
        ValueRef::Real(n) => Value::from(n),
        ValueRef::Text(text) => Value::from(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => {
            let mut hex = String::with_capacity(bytes.len() * 2);
            for byte in bytes {
                let _ = write!(hex, "{byte:02x}");
            }
            Value::from(hex)
        }
    }
}
