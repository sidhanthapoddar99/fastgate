//! The runs in a zip that `fastgate export` wrote. The zip can come from anyone, so it is read as
//! a stream from its start: no name in it is used as a path, nothing of it is written, and how
//! much of it is unpacked has an end.

use fastgate_analytics::Reader;
use fastgate_analytics::store::{COMMAND_TABLES, Import};
use fastgate_base::format::bytes;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use zip::read::read_zipfile_from_stream;

/// Where an export keeps the store's tables, and what each one's file ends with.
const TABLES: &str = "analytics/";
const ROWS: &str = ".jsonl";

/// How much of a zip is read. A year of a machine with 1,600 runs a day, the longest that a history
/// can be, takes a little over half of these bytes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// The entries up to the last table: the settings files and the tables.
    pub(super) entries: usize,
    /// The unpacked bytes of all the tables together.
    pub(super) unpacked: u64,
}

pub(super) const LIMITS: Limits = Limits {
    entries: 10_000,
    unpacked: 2 << 30,
};

/// The store of the zip at `path`, and the tables and columns in it that this build does not know.
pub(super) fn read(path: &Path, limits: Limits) -> Result<(Reader, Vec<String>), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut zip = BufReader::new(file);
    let mut import = Import::new().map_err(|d| d.cause)?;
    let (mut left, mut found) = (limits.unpacked, 0);
    for seen in 0.. {
        let entry = read_zipfile_from_stream(&mut zip);
        let Some(entry) = entry.map_err(|e| format!("it is no whole zip: {e}"))? else {
            break;
        };
        if seen == limits.entries {
            let many = limits.entries;
            return Err(format!("no table comes among its first {many} files"));
        }
        let name = entry
            .name()
            .map_err(|e| format!("it holds a bad name: {e}"))?;
        let Some(table) = name.strip_prefix(TABLES).and_then(|n| n.strip_suffix(ROWS)) else {
            // The tables stand together, and the logs after them can be long.
            if found > 0 {
                break;
            }
            continue;
        };
        let table = table.to_owned();
        if !import.knows(&table) || !COMMAND_TABLES.contains(&&*table) {
            continue;
        }
        found += 1;
        let mut rows = BufReader::new(entry.take(left));
        let read = import.rows(&table, &mut rows);
        left = rows.get_ref().limit();
        // The limit cuts a row in two, which is no fault of the row.
        if left == 0 {
            let most = bytes(limits.unpacked);
            return Err(format!("its tables unpack to more than {most}"));
        }
        read?;
    }
    if found == 0 {
        return Err("it holds no runs; give a zip that `fastgate export` wrote".into());
    }
    import.done().map_err(|d| d.cause)
}
