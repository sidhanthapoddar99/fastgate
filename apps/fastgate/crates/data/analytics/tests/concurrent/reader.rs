//! The reader the parent runs on a thread from before the children create the home until they are
//! done. It creates nothing: it lists and reads by path. It records every fault: a file that is not
//! whole, a file or folder that disappeared after it was first seen, a read error, a store that fails
//! to open for any reason other than not existing or not being set up yet, or for any reason once it
//! was read, a batch that is not whole in one snapshot, a writer's rounds with a gap, a row of the
//! killed transaction, and a failed quick check.

use super::children::project_path;
use super::payload::whole;
use super::{PROJECTS, ROWS};
use fastgate_analytics::{Reader, store::MIGRATIONS};
use fastgate_base::fs::atomic;
use fastgate_diag::codes::home as code;
use fastgate_store::Area;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(crate) struct Seen {
    /// Full passes over every file and the store.
    pub passes: u64,
    pub file_reads: u64,
    pub store_reads: u64,
    pub faults: Vec<String>,
}

/// What one reader remembers between passes.
#[derive(Default)]
struct Memory {
    published: BTreeSet<PathBuf>,
    folders: BTreeSet<PathBuf>,
    store_read: bool,
}

/// Reads every file and the store under `root` until `stop`.
pub(crate) fn read_all(root: &Path, stop: &AtomicBool, seen: &Mutex<Seen>) {
    let dirs: Vec<PathBuf> = PROJECTS.iter().map(|p| project_path(root, p)).collect();
    let store = Area::Store.path(root);
    let mut memory = Memory::default();
    while !stop.load(Ordering::Relaxed) {
        let mut faults = Vec::new();
        let files = read_files(&dirs, &mut memory, &mut faults);
        let stores = u64::from(read_store(&store, &mut memory, &mut faults));
        let mut s = seen.lock().expect("lock");
        s.passes += 1;
        s.file_reads += files;
        s.store_reads += stores;
        s.faults.extend(faults);
    }
}

fn read_files(dirs: &[PathBuf], memory: &mut Memory, faults: &mut Vec<String>) -> u64 {
    let mut present = BTreeSet::new();
    for dir in dirs {
        list(dir, memory, &mut present, faults);
    }
    for gone in memory.published.difference(&present) {
        faults.push(format!(
            "{} disappeared after it was published",
            gone.display()
        ));
    }
    let files = present.iter().filter(|p| read_one(p, faults)).count() as u64;
    memory.published.extend(present);
    files
}

/// Adds the files in `dir` to `present`. A folder may be missing until it is first seen.
fn list(
    dir: &Path,
    memory: &mut Memory,
    present: &mut BTreeSet<PathBuf>,
    faults: &mut Vec<String>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !memory.folders.contains(dir) => {
            return;
        }
        Err(e) => return faults.push(format!("{}: {e}", dir.display())),
    };
    memory.folders.insert(dir.to_owned());
    for entry in entries {
        match entry {
            Ok(e) => {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with(atomic::TEMP_PREFIX) && name != ".project-id" {
                    present.insert(e.path());
                }
            }
            Err(e) => faults.push(format!("{}: {e}", dir.display())),
        }
    }
}

/// Reads one file; returns whether it was whole.
fn read_one(path: &Path, faults: &mut Vec<String>) -> bool {
    match std::fs::read(path) {
        Ok(bytes) if whole(&bytes) => true,
        Ok(bytes) => {
            faults.push(format!(
                "{}: {} bytes, not whole",
                path.display(),
                bytes.len()
            ));
            false
        }
        Err(e) => {
            faults.push(format!("{}: {e}", path.display()));
            false
        }
    }
}

/// One snapshot of the store; returns whether it was read. Until the first good read, a store that
/// is not there yet, looked at before the open since a store never disappears, or not set up yet
/// is fine.
fn read_store(path: &Path, memory: &mut Memory, faults: &mut Vec<String>) -> bool {
    let existed = path.exists();
    if !existed && !memory.store_read {
        return false;
    }
    match Reader::open(path, MIGRATIONS) {
        Ok(r) => {
            memory.store_read = true;
            check_store(&r, faults)
        }
        Err(d) if !memory.store_read && d.code.id == code::STORE_NOT_SET_UP.id => false,
        Err(d) => {
            faults.push(format!("the store could not be read: {}", d.cause));
            false
        }
    }
}

/// Each batch is whole, each writer's rounds run from 0 with no gap, the killed transaction left
/// nothing, and the quick check passes. Returns whether the read worked.
fn check_store(r: &Reader, faults: &mut Vec<String>) -> bool {
    let conn = r.connection();
    let counts: rusqlite::Result<Vec<(String, u32)>> = conn
        .prepare(
            "SELECT value, count(*) FROM meta WHERE key <> 'oldest_usable_schema' GROUP BY value",
        )
        .and_then(|mut st| {
            st.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        });
    let counts = match counts {
        Ok(c) => c,
        Err(e) => {
            faults.push(format!("the store's rows could not be read: {e}"));
            return false;
        }
    };
    faults.extend(batch_faults(&counts));
    match conn.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0)) {
        Ok(ok) if ok == "ok" => true,
        other => {
            faults.push(format!("quick_check: {other:?}"));
            false
        }
    }
}

/// The faults in one snapshot's counts of rows by value, `w<writer>-r<round>`.
pub(crate) fn batch_faults(counts: &[(String, u32)]) -> Vec<String> {
    let mut faults = Vec::new();
    let mut rounds: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
    for (value, n) in counts {
        let Some((writer, round)) = value.split_once("-r").filter(|(w, _)| w.starts_with('w'))
        else {
            faults.push(format!(
                "{n} rows of value {value:.12}: the killed transaction's"
            ));
            continue;
        };
        if *n != ROWS {
            faults.push(format!("{value} has {n} rows: half a batch"));
        }
        rounds
            .entry(writer)
            .or_default()
            .extend(round.parse::<u32>().ok());
    }
    for (writer, seen) in rounds {
        if seen.iter().copied().ne(0..seen.len() as u32) {
            faults.push(format!("{writer} committed rounds {seen:?}: a gap"));
        }
    }
    faults
}
