//! The reader the parent runs on a thread while the children write. It records every fault: a file
//! that is not whole, a file that disappeared after it was first seen, a read error, a store that
//! cannot be read once it existed, a writer whose rows are not whole batches in one snapshot, a row
//! of the killed transaction, and a failed quick check.

use super::children::project_dir;
use super::payload::whole;
use super::{PROJECTS, ROWS};
use fast_gate_home::{Area, Home, Reader, atomic, store::MIGRATIONS};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub struct Seen {
    pub file_reads: u64,
    pub store_reads: u64,
    pub faults: Vec<String>,
}

/// Reads every file and the store until `stop`.
pub fn read_all(home: &Home, stop: &AtomicBool, seen: &Mutex<Seen>) {
    let dirs: Vec<PathBuf> = PROJECTS.iter().map(|p| project_dir(home, p)).collect();
    let store = home.path(Area::Store);
    let mut published: BTreeSet<PathBuf> = BTreeSet::new();
    let mut store_seen = false;
    while !stop.load(Ordering::Relaxed) {
        let mut faults = Vec::new();
        let files = read_files(&dirs, &mut published, &mut faults);
        let mut stores = 0;
        match Reader::open(&store, MIGRATIONS) {
            Ok(r) => {
                store_seen = true;
                if check_store(&r, &mut faults) {
                    stores = 1;
                }
            }
            Err(d) if store_seen => faults.push(format!("the store stopped opening: {}", d.cause)),
            Err(_) => {}
        }
        let mut s = seen.lock().expect("lock");
        s.file_reads += files;
        s.store_reads += stores;
        s.faults.extend(faults);
    }
}

fn read_files(
    dirs: &[PathBuf],
    published: &mut BTreeSet<PathBuf>,
    faults: &mut Vec<String>,
) -> u64 {
    let mut files = 0;
    let mut present = BTreeSet::new();
    for dir in dirs {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                faults.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let path = match entry {
                Ok(e) => e.path(),
                Err(e) => {
                    faults.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with(atomic::TEMP_PREFIX) || name == ".project-id" {
                continue;
            }
            present.insert(path.clone());
            match std::fs::read(&path) {
                Ok(bytes) if whole(&bytes) => files += 1,
                Ok(bytes) => faults.push(format!("{name}: {} bytes, not whole", bytes.len())),
                Err(e) => faults.push(format!("{name}: {e}")),
            }
        }
    }
    for gone in published.difference(&present) {
        faults.push(format!(
            "{} disappeared after it was published",
            gone.display()
        ));
    }
    published.extend(present);
    files
}

/// One snapshot of the store: each writer's rows are whole batches, the killed transaction left
/// nothing, and the quick check passes. Returns whether the read worked.
fn check_store(r: &Reader, faults: &mut Vec<String>) -> bool {
    let conn = r.connection();
    let counts: rusqlite::Result<BTreeMap<String, u32>> = conn
        .prepare(
            "SELECT value, count(*) FROM meta WHERE key <> 'oldest_usable_schema' GROUP BY value",
        )
        .and_then(|mut st| {
            st.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
            })?
            .collect()
        });
    let counts = match counts {
        Ok(c) => c,
        Err(e) => {
            faults.push(format!("the store's rows could not be read: {e}"));
            return false;
        }
    };
    for (who, n) in &counts {
        if !who.starts_with('w') {
            faults.push(format!("{n} rows of the killed transaction are visible"));
        } else if n % ROWS != 0 {
            faults.push(format!("{who} has {n} rows: half a batch"));
        }
    }
    match conn.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0)) {
        Ok(ok) if ok == "ok" => true,
        other => {
            faults.push(format!("quick_check: {other:?}"));
            false
        }
    }
}
