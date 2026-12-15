//! The ignored files that count one by one.

use super::Digests;
use super::walk::{Folder, too_much};
use crate::files::pool::each;
use crate::files::scan::{Scan, Table};
use crate::files::seen::{Look, Seen};
use crate::files::stamp::{Stamp, sealed, unreadable};
use crate::files::store;
use crate::files::{Opens, Stop};
use fastgate_base::forbidden;
use fastgate_base::fs::file::is_link;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A folder counts by content up to these sizes, and by path, size and time above them.
const READ_FILES: usize = 5_000;
const READ_BYTES: u64 = 256 << 20;
/// Ignored files beside listed ones count by content up to this many.
const READ_LOOSE: usize = 2_000;
/// The index of ignored files is written when a look had to read more than this, because reading
/// little costs less than a file more to keep.
const STALE_FILES: usize = 100;
const STALE_BYTES: u64 = 8 << 20;

/// What counts file by file.
pub(super) struct Output {
    pub(super) folders: Vec<Folder>,
    pub(super) loose: Vec<String>,
}

/// What stands for each file that counts.
#[derive(Default)]
pub(super) struct Read {
    pub(super) files: Digests,
    pub(super) revisions: Digests,
    /// Which of them are credential files.
    pub(super) unopened: Vec<PathBuf>,
    /// Which of them are links to folders, which count by their text alone.
    pub(super) folder_links: Vec<String>,
}

/// One file to look at, and whether its content counts or its size and time.
type Wish = (String, bool);

impl Output {
    /// Looks at every file. `index` keeps the stamps of those that were read for the next look. Of
    /// a file that `opens` leaves out, only the name counts.
    pub(super) fn read(
        mut self,
        look: &Arc<Look>,
        index: &Path,
        opens: Option<&Opens>,
    ) -> Result<Read, Stop> {
        let names = opens.map(|opens| self.names(look, opens));
        let small = self.loose.len() <= READ_LOOSE;
        let mut wishes: Vec<Wish> = self.loose.into_iter().map(|path| (path, small)).collect();
        for folder in &self.folders {
            let small = folder.files.len() <= READ_FILES && folder.bytes <= READ_BYTES;
            wishes.extend(folder.files.iter().map(|path| (path.clone(), small)));
        }
        wishes.sort_unstable();
        wishes.dedup_by(|next, kept| next.0 == kept.0);
        let wishes = Arc::new(wishes);
        let known = store::read(index, &look.root).map_or_else(Table::default, |kept| kept.table);
        let (at, hints) = (Arc::clone(look), known.clone());
        let rows = each(
            Arc::clone(&wishes),
            look.until,
            move |(path, read): &Wish| one(&at, path, *read, hints.at(path).as_ref()),
        );
        let mut rows = wishes.iter().zip(rows);
        if let Some(((path, _), _)) = rows.clone().find(|(_, row)| row.is_none()) {
            let within = |folder: &&Folder| Path::new(path).starts_with(&folder.path);
            return Err(match self.folders.iter().find(within) {
                Some(folder) => too_much(&folder.path, "could not be read in time"),
                None => Stop::Late,
            });
        }
        let mut read = Read::default();
        let found = rows.try_fold(Vec::new(), |mut found, ((path, _), row)| {
            let (seen, folder) = row.unwrap_or(Err(Stop::Late))?;
            if folder {
                read.folder_links.push(path.clone());
            }
            found.push((path.clone(), seen));
            Ok::<_, Stop>(found)
        })?;
        for (path, seen) in &found {
            read.add(path, seen);
        }
        let names = names.into_iter().flatten();
        read.files.extend(names.map(|path| (path, named())));
        keep(index, look, &known, found);
        Ok(read)
    }
}

/// What stands for a file whose name alone counts.
pub(super) fn named() -> [u8; 32] {
    sealed(&[b"name"])
}

impl Output {
    /// Takes out the files that count by name. A link leads its readers elsewhere, so it stays.
    fn names(&mut self, look: &Look, opens: &Opens) -> Vec<String> {
        let mut names = Vec::new();
        let files = self.folders.iter_mut().map(|folder| &mut folder.files);
        for paths in files.chain([&mut self.loose]) {
            let stays = |path: &String| {
                let link = || look.root.join(path).symlink_metadata();
                opens.holds(Path::new(path)) || !link().is_ok_and(|meta| meta.is_file())
            };
            let (opened, named) = std::mem::take(paths).into_iter().partition(stays);
            *paths = opened;
            names.extend::<Vec<_>>(named);
        }
        names
    }
}

impl Read {
    fn add(&mut self, path: &str, seen: &Seen) {
        if seen.unopened {
            self.unopened.push(PathBuf::from(path));
        }
        if seen.stamp.is_some() {
            let state = [seen.kind as u8, u8::from(seen.executable)];
            let content = sealed(&[&state, &seen.digest]);
            self.files.insert(path.to_owned(), content);
            let numbers = seen.revision().into_iter().flatten();
            let numbers: Vec<u8> = numbers.flat_map(u64::to_le_bytes).collect();
            self.revisions.insert(path.to_owned(), sealed(&[&numbers]));
        }
    }
}

/// Writes the index again when this look read much that the next one need not. A lost index costs
/// time and never an answer.
fn keep(index: &Path, look: &Look, known: &Table, found: Vec<(String, Seen)>) {
    let fresh = |(path, seen): &&(String, Seen)| {
        seen.quiet && !known.at(path).is_some_and(|known| known.same(seen))
    };
    let stale: Vec<u64> = found
        .iter()
        .filter(fresh)
        .map(|(_, seen)| seen.size())
        .collect();
    if stale.len() <= STALE_FILES && stale.iter().sum::<u64>() <= STALE_BYTES {
        return;
    }
    let (paths, rows): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    let scan = Scan {
        paths: Arc::new(paths),
        rows: rows.into_iter().map(|seen| Ok(Some(seen))).collect(),
        read: 0,
        stale: 0,
    };
    let _ = store::write(index, &look.root, &scan);
}

/// What stands for the file at `path`: its content, or its size and time when `read` is false.
/// How the ignored file at `path` counts, and whether it is a link to a folder.
fn one(look: &Look, path: &str, read: bool, hint: Option<&Seen>) -> Result<(Seen, bool), Stop> {
    let full = look.root.join(path);
    let Some((meta, stamp)) = Stamp::at(&full).map_err(|why| unreadable(path, &why))? else {
        return Ok((Seen::ABSENT, false));
    };
    // What lies behind a link to a folder counts where it lies, so the text counts alone.
    if is_link(&meta) && fs::metadata(&full).is_ok_and(|meta| meta.is_dir()) {
        let text = fs::read_link(&full).map_err(|why| unreadable(path, &why))?;
        let text = sealed(&[b"link", text.as_os_str().as_encoded_bytes()]);
        let seen = Seen {
            digest: text,
            quiet: false,
            ..look.private(stamp, None)
        };
        return Ok((seen.opened(), true));
    }
    if read || forbidden(Path::new(path)) {
        return Ok((look.at(path, hint)?, false));
    }
    let seen = look.private(stamp, None).opened();
    let seen = Seen {
        quiet: false,
        ..seen
    };
    Ok((seen, false))
}
