//! What changed since the last build in a folder, where the build tool itself would miss it. Make
//! and Ninja compare times, so a file with new contents and an old time, as `mv`, `cp -p` or a
//! system update leaves one, stays built from its old contents. And no build tool sees a new file
//! that a `file(GLOB)` would take.

use fastgate_base::fs::file;
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use fastgate_workspace::git::{Repo, in_a_checkout};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A moment, in seconds and nanoseconds of Unix time.
pub(crate) type Moment = (i64, i64);

/// Whether a file with the time `at` was written at or after `moment`. A file's time comes from a
/// clock that ticks up to 10 ms late, so a little before counts too.
pub(crate) fn since(at: Moment, moment: Moment) -> bool {
    (at.0 - moment.0) * 1_000_000_000 + at.1 - moment.1 > -50_000_000
}

/// A file's size, the time its contents changed and the time its record changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp(u64, Moment, Option<Moment>);

impl Stamp {
    /// The stamp of the file at `path`, links followed, or `None` when there is none.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        Self::of_meta(&fs::metadata(path).ok()?)
    }

    /// A folder's times move with every file in it, and a device has no contents, so each of them
    /// only is there or is not.
    pub(crate) fn of_meta(meta: &fs::Metadata) -> Option<Self> {
        if !meta.is_file() && !meta.is_symlink() {
            return Some(Self(0, (0, 0), None));
        }
        let written = moment(meta.modified().ok()?);
        Some(Self(meta.len(), written, file::changed(meta)))
    }

    /// The stamp of a file that changed while it was read. No file has it.
    pub(crate) const UNKNOWN: Self = Self(u64::MAX, (0, 0), None);

    pub(crate) fn touched_since(self, moment: Moment) -> bool {
        since(self.1, moment) || self.2.is_some_and(|changed| since(changed, moment))
    }
}

/// One file the folder's builds can read, as the last one found it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Known {
    /// `None` when it was gone, or changed while the build ran, so what the build read of it is not
    /// known.
    stamp: Option<Stamp>,
    /// It is one of the checkout's own files.
    listed: bool,
    /// A compiler read it.
    compiled: bool,
    /// The hash of a compiled file's bytes while it keeps `stamp`, so each is read once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bytes: Option<CompiledDigest>,
}

impl Known {
    /// The file at `path` as a look finds it now, with what is still true of `before`.
    fn look(path: &str, listed: bool, before: Option<&Self>) -> Self {
        let stamp = Stamp::of(Path::new(path));
        let same = before.filter(|known| known.stamp == stamp);
        Self {
            stamp,
            listed,
            compiled: before.is_some_and(|known| known.compiled),
            bytes: same.and_then(|known| known.bytes.clone()),
        }
    }

    /// The hash of the bytes the build read, or `None` when the file at `path` no longer is the
    /// one it read, or cannot be read.
    fn bytes(&mut self, path: &Path) -> Option<CompiledDigest> {
        let stamp = self.stamp?;
        if self.bytes.is_none() {
            let hash = Sha256::digest(fs::read(path).ok()?).into();
            let same = Stamp::of(path) == Some(stamp);
            self.bytes = same.then_some(CompiledDigest::File(hash));
        }
        self.bytes.clone()
    }
}

/// Every file that mattered to a build in the folder, by its path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Files(BTreeMap<String, Known>);

/// What the configure call has to do about the files that changed, the least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Configure {
    /// Nothing: the build tool calls CMake itself when a file it read is newer.
    Keep,
    /// Run in the folder as it is, because files came or went.
    Again,
    /// Run without the old cache, because a project's file changed and the cache keeps the values
    /// its old text set.
    FreshCache,
}

impl Files {
    /// The files as they are now: those the checkout lists at this moment, and those a build read
    /// before.
    pub(crate) fn look(&self, root: &Path) -> Result<Self, String> {
        let mut now: BTreeMap<String, Known> = BTreeMap::new();
        for path in listed(root)? {
            let known = Known::look(&path, true, self.0.get(&path));
            now.insert(path, known);
        }
        for (path, known) in &self.0 {
            now.entry(path.clone())
                .or_insert_with(|| Known::look(path, false, Some(known)));
        }
        Ok(Self(now))
    }

    /// What the files `now` ask of the configure call, after a build that found these ones.
    pub(crate) fn configure(&self, now: &Self) -> Configure {
        let here = |known: &&Known| known.listed && known.stamp.is_some();
        let mut names_differ = false;
        for (path, new) in &now.0 {
            let old = self.0.get(path);
            let (was, is) = (old.filter(here), Some(new).filter(here));
            let changed = was.map(|was| was.stamp) != is.map(|is| is.stamp);
            if changed && is_cmake(path) {
                return Configure::FreshCache;
            }
            names_differ |= was.is_some() != is.is_some();
        }
        if names_differ {
            return Configure::Again;
        }
        Configure::Keep
    }

    /// A file among `now` whose change the build tool cannot see, when there is one: it differs
    /// from what the build that ended at `built` read, and its time is older than that end. Or it is
    /// a new file that can hide a header of the same name from an include. `named` says whether a
    /// build rule names a file no compiler read.
    pub(crate) fn unseen<'n>(
        &self,
        now: &'n Self,
        built: Moment,
        named: &dyn Fn(&str) -> bool,
    ) -> Option<&'n str> {
        let compiled = self.0.iter().filter(|(_, known)| known.compiled);
        let read: BTreeSet<&OsStr> = compiled.filter_map(|(path, _)| name(path)).collect();
        let unseen = |(path, new): &(&String, &Known)| {
            let Some(stamp) = new.stamp else {
                return false;
            };
            match self.0.get(*path) {
                Some(old) => {
                    let late = old.stamp != new.stamp && stamp.1 <= built;
                    late && (new.compiled || named(path))
                }
                None => !is_source(path) && name(path).is_some_and(|name| read.contains(name)),
            }
        };
        now.0.iter().find(unseen).map(|(path, _)| path.as_str())
    }

    /// Adds the files `paths` that a build read that started at `started`, after the look that made
    /// these ones. `compiled` says that compilers read them, and not CMake.
    pub(crate) fn read(&mut self, paths: &BTreeSet<String>, started: Moment, compiled: bool) {
        for path in paths {
            let now = Stamp::of(Path::new(path));
            let known = self.0.entry(path.clone()).or_insert_with(|| Known {
                stamp: now.filter(|stamp| !stamp.touched_since(started)),
                listed: false,
                compiled,
                bytes: None,
            });
            known.compiled |= compiled;
            known.stamp = known.stamp.filter(|stamp| Some(*stamp) == now);
        }
    }

    /// Every file that the compilers read for what stands in the folder after a build that read
    /// `paths` itself: the project's own, the system's headers and the compilers'. A pass rests on
    /// all of them, so one whose bytes are not known refuses the pass. It rests on the files in
    /// `configured` too, which CMake read. CMake names all of those each time, so one that the
    /// project no longer takes in stops counting.
    pub(crate) fn compiled(
        &mut self,
        paths: &BTreeSet<String>,
        configured: &BTreeSet<String>,
    ) -> CompiledInputs {
        let mut inputs = CompiledInputs::default();
        let files = self.0.iter_mut();
        for (path, known) in
            files.filter(|(path, known)| known.compiled || configured.contains(*path))
        {
            let file = Path::new(path);
            // Gone before this build, and nothing in it read the file, so no object needs it now.
            if known.stamp.is_none() && !paths.contains(path) && !file.exists() {
                continue;
            }
            match known.bytes(file) {
                Some(bytes) => drop(inputs.files.insert(file.to_owned(), bytes)),
                None => {
                    let why = format!("{path}, which the build read, changed or cannot be read");
                    inputs.refusal = Some(why);
                }
            }
        }
        if inputs.files.is_empty() && inputs.refusal.is_none() {
            let why = "the build tool does not name the files that its compilers read";
            inputs.refusal = Some(why.to_owned());
        }
        inputs
    }

    /// Files that compilers actually read (excluding configure-only files such as `configure_file`
    /// or `file(READ)` inputs).
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub(crate) fn compiler_read(&self) -> BTreeSet<PathBuf> {
        self.0
            .iter()
            .filter(|(_, known)| known.compiled)
            .map(|(path, _)| PathBuf::from(path))
            .collect()
    }
}

/// Whether CMake reads the file as a part of the project's own description.
fn is_cmake(path: &str) -> bool {
    name(path) == Some(OsStr::new("CMakeLists.txt"))
        || path.ends_with(".cmake")
        || path.ends_with(".cmake.in")
}

/// Whether the file is compiled by itself, so no `#include` finds it by its name.
fn is_source(path: &str) -> bool {
    let end = Path::new(path).extension().and_then(OsStr::to_str);
    end.is_some_and(|end| matches!(end, "c" | "cc" | "cpp" | "cxx" | "c++" | "C" | "m" | "mm"))
}

fn name(path: &str) -> Option<&OsStr> {
    Path::new(path).file_name()
}

/// The absolute path of every file below `root` that Git tracks or would add, with the files of
/// its submodules. Outside Git, every file.
fn listed(root: &Path) -> Result<Vec<String>, String> {
    if !in_a_checkout(root) {
        let mut files = Vec::new();
        walk(root, &mut |path, _| keep(path, &mut files))?;
        return Ok(files);
    }
    let names = Repo::open(root).and_then(|repo| repo.file_candidates());
    let mut files = Vec::new();
    for name in names.map_err(|why| why.cause)? {
        let path = root.join(name);
        if path.is_dir() && !path.is_symlink() {
            walk(&path, &mut |path, _| keep(path, &mut files))?;
        } else {
            keep(path, &mut files);
        }
    }
    Ok(files)
}

fn keep(path: PathBuf, files: &mut Vec<String>) {
    // A name that is not UTF-8 cannot be recorded, and no CMake file can name it.
    files.extend(path.into_os_string().into_string().ok());
}

/// Gives every file below `dir` with its metadata, and enters no link and no `.git`.
pub(crate) fn walk(dir: &Path, give: &mut dyn FnMut(PathBuf, fs::Metadata)) -> Result<(), String> {
    let unread = |why: std::io::Error| format!("{}: {why}", dir.display());
    for entry in fs::read_dir(dir).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            give(entry.path(), meta);
        } else if entry.file_name() != ".git" {
            walk(&entry.path(), give)?;
        }
    }
    Ok(())
}

/// This moment by the machine's clock.
pub(crate) fn now() -> Moment {
    moment(SystemTime::now())
}

pub(crate) fn moment(time: SystemTime) -> Moment {
    fastgate_base::time::unix(time).unwrap_or_default()
}

#[cfg(test)]
mod tests;
