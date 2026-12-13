//! The files that a build wrote, and other ignored files that count one by one.

use super::{Digests, Globs};
use crate::files::Stop;
use crate::files::pool::each;
use crate::files::seen::{Look, Seen};
use crate::files::stamp::{Stamp, refused, sealed, unreadable};
use fastgate_base::forbidden;
use fastgate_base::fs::file::is_link;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// A build folder counts by content up to these sizes, and by path, size and time above them.
const READ_FILES: usize = 5_000;
const READ_BYTES: u64 = 256 << 20;
/// Above this many entries a build folder costs more to look at than its target saves.
const MOST_ENTRIES: usize = 50_000;
/// Ignored files beside listed ones count by content up to this many.
const READ_LOOSE: usize = 2_000;

/// What counts file by file.
#[derive(Default)]
pub(super) struct Output {
    pub(super) folders: Vec<String>,
    /// Folders of which only the files that the config names count.
    pub(super) partly: Vec<String>,
    pub(super) loose: Vec<String>,
}

impl Output {
    /// What stands for each file, and which of them are credential files.
    pub(super) fn read(
        self,
        look: &Arc<Look>,
        globs: &Globs,
    ) -> Result<(Digests, Vec<PathBuf>), Stop> {
        let small = self.loose.len() <= READ_LOOSE;
        let mut parts = vec![(self.loose, small)];
        let whole = |path: &str| !globs.made(path);
        let below = |path: &str| globs.may_name_below(path) || globs.named(path);
        for folder in &self.folders {
            parts.push(files_in(look, folder, &whole, &whole)?);
        }
        for folder in &self.partly {
            let file = |path: &str| whole(path) && globs.named(path);
            parts.push(files_in(look, folder, &below, &file)?);
        }
        let (mut files, mut unopened) = (Digests::new(), Vec::new());
        for (paths, small) in parts {
            let paths = Arc::new(paths);
            let at = Arc::clone(look);
            let found = each(Arc::clone(&paths), look.until, move |path: &String| {
                one(&at, path, small)
            });
            for (path, found) in paths.iter().zip(found) {
                let seen = found.unwrap_or(Err(Stop::Late))?;
                if seen.unopened {
                    unopened.push(PathBuf::from(path));
                }
                if seen.stamp.is_some() {
                    let state = [seen.kind as u8, u8::from(seen.executable)];
                    files.insert(path.clone(), sealed(&[&state, &seen.digest]));
                }
            }
        }
        Ok((files, unopened))
    }
}

/// Every file below a build folder, in the folders that `enter` accepts and itself accepted by
/// `take`, and whether they are few enough to read.
fn files_in(
    look: &Look,
    folder: &str,
    enter: &dyn Fn(&str) -> bool,
    take: &dyn Fn(&str) -> bool,
) -> Result<(Vec<String>, bool), Stop> {
    let (mut files, mut bytes, mut entries) = (Vec::new(), 0_u64, 0);
    let mut next = vec![folder.to_owned()];
    while let Some(folder) = next.pop() {
        let failed = |why| unreadable(&folder, &why);
        for entry in fs::read_dir(look.root.join(&folder)).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().into_string();
            let name = name.map_err(|_| refused(&folder, "holds a name that is not UTF-8"))?;
            let path = format!("{folder}/{name}");
            let kind = entry.file_type().map_err(failed)?;
            entries += 1;
            if Instant::now() >= look.until {
                return Err(Stop::Late);
            }
            if entries > MOST_ENTRIES {
                let why = "lies in a build folder with more than 50,000 entries, so its target \
                           runs fresh";
                return Err(refused(&path, why));
            }
            if kind.is_dir() {
                if enter(&path) {
                    next.push(path);
                }
            } else if (kind.is_file() || kind.is_symlink()) && take(&path) {
                bytes += entry.metadata().map_or(0, |meta| meta.len());
                files.push(path);
            }
        }
    }
    let read = files.len() <= READ_FILES && bytes <= READ_BYTES;
    Ok((files, read))
}

/// What stands for the file at `path`: its content, or its size and time when `read` is false.
fn one(look: &Look, path: &str, read: bool) -> Result<Seen, Stop> {
    let full = look.root.join(path);
    let Some((meta, stamp)) = Stamp::at(&full).map_err(|why| unreadable(path, &why))? else {
        return Ok(Seen::ABSENT);
    };
    // What lies behind a link to a folder is not this folder's output, so the text counts alone.
    if is_link(&meta) && fs::metadata(&full).is_ok_and(|meta| meta.is_dir()) {
        let text = fs::read_link(&full).map_err(|why| unreadable(path, &why))?;
        let text = sealed(&[b"link", text.as_os_str().as_encoded_bytes()]);
        return Ok(Seen {
            digest: text,
            ..look.private(stamp, None)
        }
        .opened());
    }
    if read || forbidden(Path::new(path)) {
        return look.at(path, None);
    }
    Ok(look.private(stamp, None).opened())
}
