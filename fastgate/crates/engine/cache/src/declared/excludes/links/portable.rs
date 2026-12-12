//! Discover source aliases without declaring managed-store bytes reusable.

use super::{
    StorePurpose, StoreScan, internal, private, refusal,
    revision::{Revision, StoreRevision},
    unreadable,
};
use crate::{Unkeyable, declared::excludes::Store};
use fastgate_base::fs::file;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};

pub(in super::super) fn inspect(
    root: &Path,
    store: &Path,
    _: Store,
    until: Instant,
    purpose: StorePurpose,
) -> Result<StoreScan, Unkeyable> {
    if purpose == StorePurpose::Key {
        return Err(refusal(
            "portable dependency-store discovery cannot certify a cache key",
        ));
    }
    let logical = root.join(store);
    let real = fastgate_base::path::canonical(&logical).map_err(|_| unreadable(store))?;
    let resolved = internal(root, &real).ok_or_else(|| unreadable(store))?;
    let entry = logical.symlink_metadata().map_err(|_| unreadable(store))?;
    let alias = file::is_link(&entry)
        .then(|| Revision::at(&logical, &entry))
        .transpose()?;
    let meta = real.symlink_metadata().map_err(|_| unreadable(store))?;
    if !meta.is_dir() || file::is_link(&meta) {
        return Err(unreadable(store));
    }
    let directory = Revision::at(&real, &meta)?;
    let mut source_links = BTreeMap::new();
    if alias.is_some() {
        source_links.insert(store.to_owned(), resolved.to_owned());
    }
    let mut consulted = BTreeMap::new();
    let mut pending = vec![real.clone()];
    let mut remaining = 100_000usize;
    while let Some(folder) = pending.pop() {
        let before = folder.symlink_metadata().map_err(|_| unreadable(&folder))?;
        let revision = Revision::at(&folder, &before)?;
        if file::is_link(&before) || !before.is_dir() {
            return Err(unreadable(&folder));
        }
        for child in folder.read_dir().map_err(|_| unreadable(&folder))? {
            crate::probe::remaining(until).map_err(|_| unreadable(store))?;
            remaining = remaining.checked_sub(1).ok_or_else(|| unreadable(store))?;
            let child = child.map_err(|_| unreadable(&folder))?.path();
            if private(&child) {
                return Err(unreadable(&child));
            }
            let meta = child.symlink_metadata().map_err(|_| unreadable(&child))?;
            if file::is_link(&meta) {
                let id = Revision::at(&child, &meta)?;
                let target =
                    fastgate_base::path::canonical(&child).map_err(|_| unreadable(&child))?;
                let resolved = internal(root, &target).ok_or_else(|| unreadable(&child))?;
                let relative = child.strip_prefix(&real).map_err(|_| unreadable(&child))?;
                source_links.insert(store.join(relative), resolved.to_owned());
                consulted.insert(child, id);
            } else if meta.is_dir() {
                pending.push(child);
            }
        }
        consulted.insert(folder, revision);
    }
    for (path, revision) in &consulted {
        let now = path.symlink_metadata().map_err(|_| unreadable(path))?;
        if Revision::at(path, &now)? != *revision {
            return Err(unreadable(path));
        }
    }
    let now = logical.symlink_metadata().map_err(|_| unreadable(store))?;
    if fastgate_base::path::canonical(&logical).map_err(|_| unreadable(store))? != real
        || alias
            .as_ref()
            .is_some_and(|old| !Revision::at(&logical, &now).is_ok_and(|new| new == *old))
    {
        return Err(unreadable(store));
    }
    Ok(StoreScan {
        revision: StoreRevision {
            directory,
            alias,
            consulted,
        },
        links: BTreeMap::new(),
        source_links,
        interpreters: BTreeSet::new(),
    })
}
