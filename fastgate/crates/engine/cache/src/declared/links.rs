//! The folders that symbolic links in a target's derived folders lead to. A test opens the files
//! behind such a link as if they were its package's own, so each folder found is one more derived
//! folder, under the same rule: every file in it that Git tracks or would add is an input.

use super::listing::{Listing, Unusual};
use super::refusal;
use crate::Unkeyable;
use fastgate_base::forbidden;
use std::path::{Path, PathBuf};

/// `folders` and each folder of the checkout that a link below one of them leads to. A link that
/// leads outside the checkout is refused, because no input there is keyed. The stamp of a link to a
/// file holds the file's real path and bytes, so it needs nothing here.
pub(super) fn linked_folders(
    root: &Path,
    mut folders: Vec<PathBuf>,
    listing: &Listing<'_>,
    inventory: &[String],
) -> Result<Vec<PathBuf>, Unkeyable> {
    let mut next = 0;
    while let Some(folder) = folders.get(next).cloned() {
        next += 1;
        for (path, entry) in listing.unusual(root, &folder, inventory)?.iter() {
            let Unusual::Link = entry else {
                continue;
            };
            let Some(target) = target(root, path)? else {
                continue;
            };
            if !folders.iter().any(|known| target.starts_with(known)) {
                folders.push(target);
            }
        }
    }
    Ok(folders)
}

/// The folder the link at `path` leads to, or `None` for a file or for nothing.
fn target(root: &Path, path: &Path) -> Result<Option<PathBuf>, Unkeyable> {
    let refuse = |what: &str| refusal(&format!("symlink `{}` {what}", path.display()));
    let real = match fastgate_base::path::canonical(root.join(path)) {
        Ok(real) => real,
        Err(why) if fastgate_base::fs::file::is_absent(&why) => return Ok(None),
        Err(_) => return Err(refuse("could not be resolved")),
    };
    let inside = real
        .strip_prefix(root)
        .map_err(|_| refuse("leads outside the checkout"))?;
    if forbidden(inside) {
        return Err(refuse("leads to a private path"));
    }
    Ok(real.is_dir().then(|| inside.to_owned()))
}
