//! What the home holds, read without creating or changing anything.

use crate::layout::{Area, Kind};
use crate::locate::{Located, Source};
use crate::store::{MIGRATIONS, Store};
use crate::version::{self, STATE_FORMAT};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Serialize)]
pub struct Status {
    pub path: PathBuf,
    pub source: Source,
    pub exists: bool,
    /// The format in `VERSION`, or `None` before first use.
    pub version: Option<u32>,
    /// The newest format this build knows.
    pub known_version: u32,
    /// The store's schema version, or `None` before the store exists.
    pub store_schema: Option<u32>,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
    pub owner: &'static str,
    pub holds: &'static str,
    pub present: bool,
}

/// The home at `located`, as it is on disk now.
pub fn status(located: &Located) -> crate::Result<Status> {
    let root = &located.path;
    let exists = root.is_dir();
    let version = if exists { version::read(root)? } else { None };
    let store = Area::Store.path(root);
    let store_schema = if store.is_file() {
        Some(Store::open_read_only(&store, MIGRATIONS)?.schema_version()?)
    } else {
        None
    };
    Ok(Status {
        path: root.clone(),
        source: located.source,
        exists,
        version,
        known_version: STATE_FORMAT,
        store_schema,
        entries: Area::ALL
            .iter()
            .map(|a| Entry {
                name: a.name(),
                kind: a.kind(),
                owner: a.owner(),
                holds: a.holds(),
                present: a.path(root).exists(),
            })
            .collect(),
    })
}
