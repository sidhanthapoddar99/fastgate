//! The ignored files that count one by one.

use super::Digests;
use super::cover::Cover;
use super::walk::{Folder, runs, runs_by_name, too_much};
use crate::files::pool::each;
use crate::files::scan::{Scan, Table};
use crate::files::seen::{Look, Seen};
use crate::files::stamp::{Stamp, sealed, unreadable};
use crate::files::store;
use crate::files::{Opens, Stop};
use fastgate_base::forbidden;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fastgate_base::ignored::{READ_BYTES, READ_FILES};
/// Ignored files beside listed ones count by content up to this many.
const READ_LOOSE: usize = 2_000;

/// What counts file by file.
pub(super) struct Output {
    pub(super) folders: Vec<Folder>,
    pub(super) loose: Vec<String>,
    /// Count directory links by text and file links by text and destination.
    /// Neither kind should push loose files past their content limit.
    pub(super) links: Vec<String>,
    /// What the walk listed, which says which kept rows of the index are gone.
    pub(super) cover: Cover,
}

/// What stands for each file that counts.
#[derive(Default)]
pub(super) struct Read {
    pub(super) files: Digests,
    pub(super) revisions: Digests,
    /// Which of them are credential files.
    pub(super) unopened: Vec<PathBuf>,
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
        guard_programs: bool,
    ) -> Result<(Read, Cover), Stop> {
        let _timer = fastgate_base::trace::span("cache_ignored_stamps");
        let names = opens.map(|opens| self.names(look, opens));
        let small = self.loose.len() <= READ_LOOSE;
        let mut wishes: Vec<Wish> = self.loose.into_iter().map(|path| (path, small)).collect();
        wishes.extend(self.links.into_iter().map(|path| (path, true)));
        for folder in &self.folders {
            let small = folder.files.len() <= READ_FILES && folder.bytes <= READ_BYTES;
            wishes.extend(folder.files.iter().map(|path| (path.clone(), small)));
        }
        wishes.sort_unstable();
        wishes.dedup_by(|next, kept| {
            if next.0 != kept.0 {
                return false;
            }
            // An explicit read keeps its content proof even when the
            // same path also belongs to a large output folder.
            kept.1 |= next.1;
            true
        });
        fastgate_base::trace::record_ignored_files_stamped(wishes.len() as u64);
        let wishes = Arc::new(wishes);
        let known = store::read(index, &look.root).map_or_else(Table::default, |kept| kept.table);
        let (at, hints) = (Arc::clone(look), known.clone());
        let rows = each(
            Arc::clone(&wishes),
            look.until,
            move |(path, read): &Wish| {
                one(&at, path, *read, hints.at(path).as_ref(), guard_programs)
            },
        );
        let mut rows = wishes.iter().zip(rows);
        if let Some(((path, _), _)) = rows.clone().find(|(_, row)| row.is_none()) {
            let within = |folder: &&Folder| Path::new(path).starts_with(&folder.path);
            return Err(match self.folders.iter().find(within) {
                Some(folder) => too_much(&look.exclude, &folder.path, "could not be read in time"),
                None => Stop::Late,
            });
        }
        let mut read = Read::default();
        let found = rows.try_fold(Vec::new(), |mut found, ((path, _), row)| {
            found.push((path.clone(), row.unwrap_or(Err(Stop::Late))?));
            Ok::<_, Stop>(found)
        })?;
        for (path, seen) in &found {
            read.add(path, seen);
        }
        let names = names.into_iter().flatten();
        read.files.extend(names.map(|path| (path, named())));
        keep(index, look, &known, found, &self.cover);
        Ok((read, self.cover))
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
    pub(super) fn add(&mut self, path: &str, seen: &Seen) {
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

/// Writes the index again when a row differs from what this look found: a file that changed,
/// one that is new, one whose stamp can vouch now, or one that is gone. A look that finds every
/// row as it was writes nothing. Rows of files this look did not visit stay unless the walk listed
/// their folder, so a look over other folders never makes this one read its files again. A lost
/// index costs time and never an answer, because a row is only a hint that a fresh stat checks.
fn keep(index: &Path, look: &Look, known: &Table, found: Vec<(String, Seen)>, cover: &Cover) {
    let (differs, rowed) = compare(known, &found);
    // When the look visited every kept row, none can be gone, and no set is built.
    let unvisited: Vec<&String> = if rowed == known.paths.len() {
        Vec::new()
    } else {
        let visited: BTreeSet<&str> = found.iter().map(|(path, _)| path.as_str()).collect();
        let unvisited = known.paths.iter();
        unvisited
            .filter(|path| !visited.contains(path.as_str()))
            .collect()
    };
    let (gone, stays) = cover.split(unvisited);
    if !differs && gone.is_empty() {
        return;
    }
    let stays = stays.into_iter().map(|path| (path.clone(), None));
    let found = found.into_iter().map(|(path, seen)| (path, Some(seen)));
    let mut rows: Vec<(String, Option<Seen>)> = found.chain(stays).collect();
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let (paths, rows): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let scan = Scan {
        paths: Arc::new(paths),
        rows: rows.into_iter().map(Ok).collect(),
        read: 0,
        stale: 0,
    };
    let _ = store::write_keeping(index, &look.root, &scan, Some(known));
}

/// Whether a row differs from what the look found, and how many found files have a row.
fn compare(known: &Table, found: &[(String, Seen)]) -> (bool, usize) {
    let (mut differs, mut rowed) = (false, 0);
    for (path, seen) in found {
        let Some(at) = known.position(path) else {
            differs = true;
            continue;
        };
        rowed += 1;
        differs |= known.seen[at].map_or(seen.quiet, |row| !row.same(seen));
    }
    (differs, rowed)
}

/// What stands for the file at `path`: its content, or its size and time when `read` is false.
pub(super) fn one(
    look: &Look,
    path: &str,
    read: bool,
    hint: Option<&Seen>,
    guard_programs: bool,
) -> Result<Seen, Stop> {
    let full = look.root.join(path);
    let Some((meta, stamp)) = Stamp::at(&full).map_err(|why| unreadable(path, &why))? else {
        return Ok(Seen::ABSENT);
    };
    // What lies behind a link to a folder counts where it lies, so the text counts alone.
    if meta.is_symlink() && fs::metadata(&full).is_ok_and(|meta| meta.is_dir()) {
        let text = fs::read_link(&full).map_err(|why| unreadable(path, &why))?;
        let text = sealed(&[b"link", text.as_os_str().as_encoded_bytes()]);
        let seen = Seen {
            digest: text,
            quiet: false,
            ..look.private(stamp, None)
        };
        return Ok(seen.opened());
    }
    // A program may be restored with its old size and time, and changing
    // a link's destination need not touch the link. The content index checks
    // both revisions before reusing a digest, even above the folder limits.
    let program = meta.is_symlink() || runs(path, &meta);
    if guard_programs && program {
        return Err(crate::files::stamp::refused(
            path,
            "needs a reliable change time to reuse a program or file link beyond the Windows listing limit",
        ));
    }
    if read || program || forbidden(Path::new(path)) {
        let seen = look.at(path, hint)?;
        // A private file that nothing can run counts by its size and times, also behind a link.
        let runnable = || {
            let real = fastgate_base::path::canonical(&full);
            seen.executable
                || runs_by_name(Path::new(path))
                || real.map_or(true, |real| runs_by_name(&real))
        };
        if program && seen.unopened && runnable() {
            return Err(Stop::Refused(
                "a protected program or link target cannot be verified by content".into(),
            ));
        }
        return Ok(seen);
    }
    let seen = look.private(stamp, None).opened();
    Ok(Seen {
        quiet: false,
        ..seen
    })
}
