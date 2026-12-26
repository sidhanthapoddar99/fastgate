//! The files that globs name below the project, and what is in them.

use super::record::Files;
use fastgate_base::fs::file;
use fastgate_base::hex;
use fastgate_base::ignored::{CACHE_TAG, NODE_CACHES, TOOL_CACHES, ctest_note};
use fastgate_cache::outputs::{cache_name, tagged};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::{Chosen, taken};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

/// The most entries that one look goes over.
const MOST: usize = 200_000;

/// Whether a walk counts installed packages. Tool caches count only at a named start.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Caches {
    /// An input or a folder behind a link to one.
    Pass,
    /// A recipe can itself install packages and leave links to them.
    Count,
}

pub(super) fn is_glob(text: &str) -> bool {
    text.contains(['*', '?', '[', '{'])
}

/// Whether `glob`, which is no pattern, is `path` or a folder above it.
pub(super) fn covers(glob: &str, path: &str) -> bool {
    path.strip_prefix(glob)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Every file that `globs` name, from the project's main folder. A glob that names a folder names
/// all files in it, and a later one with `!` leaves files out again.
pub(super) fn list(
    root: &Path,
    globs: &[Pattern],
    caches: Caches,
) -> Result<BTreeSet<String>, String> {
    let mut faults = Vec::new();
    let Some(set) = Chosen::new(globs, "a recipe's files", &mut faults) else {
        return Err("a glob is not valid".into());
    };
    let mut walk = Walk::new(root, Some(set), caches);
    for start in taken(globs)
        .map(|glob| start(&glob.glob))
        .collect::<BTreeSet<_>>()
    {
        walk.enter(&start)?;
    }
    Ok(walk.found)
}

/// The file `path`, or every file below that folder.
pub(super) fn below(root: &Path, path: &str, caches: Caches) -> Result<BTreeSet<String>, String> {
    let mut walk = Walk::new(root, None, caches);
    walk.enter(path)?;
    Ok(walk.found)
}

/// The part of a glob before its first folder with a wildcard.
fn start(glob: &str) -> String {
    let plain = glob.split('/').take_while(|part| !is_glob(part));
    plain.collect::<Vec<_>>().join("/")
}

struct Walk<'a> {
    root: &'a Path,
    /// The files that it takes, or every one.
    set: Option<Chosen>,
    caches: Caches,
    visited: usize,
    /// The real folders on the way down, so a link that leads up ends the walk.
    above: Vec<std::path::PathBuf>,
    found: BTreeSet<String>,
}

impl<'a> Walk<'a> {
    fn new(root: &'a Path, set: Option<Chosen>, caches: Caches) -> Self {
        Self {
            root,
            set,
            caches,
            visited: 0,
            above: Vec::new(),
            found: BTreeSet::new(),
        }
    }

    fn enter(&mut self, path: &str) -> Result<(), String> {
        let full = self.root.join(path);
        let told = |why: std::io::Error| format!("`{path}` could not be read: {why}");
        let kind = match std::fs::metadata(&full) {
            Ok(meta) => meta.file_type(),
            // A link that leads nowhere is a file with its own content.
            Err(_) if full.symlink_metadata().is_ok() => {
                self.add(path.to_owned());
                return Ok(());
            }
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(why) => return Err(told(why)),
        };
        if !kind.is_dir() {
            self.add(path.to_owned());
            return Ok(());
        }
        self.folder(path, &full)
    }

    /// Each glob starts at its literal prefix. Only a cache reached below that
    /// start is incidental. Read a tag only when the listing shows one, before
    /// descending into any of the folder's children.
    fn folder(&mut self, path: &str, full: &Path) -> Result<(), String> {
        let told = |why: std::io::Error| format!("`{path}` could not be read: {why}");
        let real = fastgate_base::path::canonical(full).map_err(told)?;
        if self.above.contains(&real) {
            return Ok(());
        }
        let mut children = Vec::new();
        for entry in std::fs::read_dir(full).map_err(told)? {
            let entry = entry.map_err(told)?;
            let name = entry.file_name();
            if name == CACHE_TAG && !self.above.is_empty() && tagged(full) {
                return Ok(());
            }
            self.visited += 1;
            if self.visited > MOST {
                return Err(format!(
                    "`{path}` and what else it names hold more than {MOST} files"
                ));
            }
            let name = name
                .to_str()
                .ok_or_else(|| format!("`{path}` holds a name that is no text"))?;
            let kind = entry.file_type().ok();
            if !self.passes(name, &entry.path(), kind) {
                let child = match path.is_empty() {
                    true => name.to_owned(),
                    false => format!("{path}/{name}"),
                };
                children.push((child, kind));
            }
        }
        self.above.push(real);
        for (child, kind) in children {
            self.entry(child, kind)?;
        }
        self.above.pop();
        Ok(())
    }

    /// The listing already gave the kind of most entries. Ask again only for
    /// links and entries whose kind could not be read.
    fn entry(&mut self, path: String, kind: Option<std::fs::FileType>) -> Result<(), String> {
        match kind {
            Some(kind) if kind.is_file() => {
                self.add(path);
                Ok(())
            }
            Some(kind) if kind.is_dir() => self.folder(&path, &self.root.join(&path)),
            Some(kind) if kind.is_symlink() && self.caches == Caches::Count => self.follow(&path),
            _ => self.enter(&path),
        }
    }

    /// A folder behind a link that a recipe made holds what somebody else made. Its files count, but
    /// not a tool's cache in it. A link into such a cache, as to an installed package, is a file whose
    /// content is where it leads.
    fn follow(&mut self, path: &str) -> Result<(), String> {
        let real = fastgate_base::path::canonical(self.root.join(path));
        if real.is_ok_and(|real| real.is_dir() && self.in_cache(&real)) {
            self.add(path.to_owned());
            return Ok(());
        }
        self.caches = Caches::Pass;
        let entered = self.enter(path);
        self.caches = Caches::Count;
        entered
    }

    fn in_cache(&self, folder: &Path) -> bool {
        let own = folder.strip_prefix(self.root).unwrap_or(folder);
        let mut names = own.iter().filter_map(|name| name.to_str());
        names.any(cache) || tagged(folder)
    }

    fn passes(&self, name: &str, path: &Path, kind: Option<std::fs::FileType>) -> bool {
        name == ".git"
            || ctest_note(path)
            || match self.caches {
                Caches::Pass => cache(name),
                Caches::Count => {
                    kind.is_some_and(|kind| kind.is_dir())
                        && (TOOL_CACHES.contains(&name)
                            || NODE_CACHES.contains(&name)
                                && path.parent().is_some_and(|it| it.ends_with("node_modules")))
                }
            }
    }

    fn add(&mut self, path: String) {
        if self.set.as_ref().is_none_or(|set| set.holds(&path)) {
            self.found.insert(path);
        }
    }
}

fn cache(name: &str) -> bool {
    name == "node_modules" || cache_name(name)
}

/// The fewest items for which one more thread pays: files to read, and files to ask for their state.
pub(super) const READ: usize = 32;
const ASKED: usize = 1000;

/// What `work` gives for each item, in their order, on as many threads as this process may use when
/// each has `share` items.
pub(super) fn on_threads<T: Sync, R: Send>(
    (items, share): (&[T], usize),
    work: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    let threads = fastgate_base::threads::own_or_one().min(items.len().div_ceil(share));
    let done = fastgate_base::parallel::ordered(items, threads, work);
    let done = done.into_iter();
    done.map(|done| done.unwrap_or_else(|| Err("a look at a file failed".into())))
        .collect()
}

fn told(path: &str, why: &std::io::Error) -> String {
    format!("`{path}` could not be read: {why}")
}

/// A short record can stand only for quiet files. Keep the execute bits in the same
/// order as the names so the full look needs no second metadata call.
pub(super) struct Seen {
    pub digest: Option<String>,
    executable: Vec<bool>,
}

pub(super) fn seen(root: &Path, files: &BTreeSet<String>) -> Result<Seen, String> {
    let quiet = file::quiet_before(SystemTime::now());
    let files: Vec<&String> = files.iter().collect();
    let state = |path: &&String| {
        let (mut hash, full) = (Sha256::new(), root.join(path));
        let meta = full.symlink_metadata().map_err(|why| told(path, &why))?;
        let mut steady = feed_state(&mut hash, path, &meta) < quiet;
        let mut executable = executes(&meta);
        if meta.is_symlink()
            && let Ok(behind) = full.metadata()
            && !behind.is_dir()
        {
            executable = executes(&behind);
            steady &= feed_state(&mut hash, path, &behind) < quiet;
        }
        Ok((steady, hash.finalize(), executable))
    };
    let states = on_threads((&files, ASKED), state)?;
    let mut hash = Sha256::new_with_prefix(b"recipe outputs with execute bits");
    let mut steady = true;
    let mut executable = Vec::with_capacity(states.len());
    for (quiet, state, runs) in states {
        hash.update(state);
        steady &= quiet;
        executable.push(runs);
    }
    let digest = steady.then(|| hex::encode(hash.finalize()));
    Ok(Seen { digest, executable })
}

fn executes(meta: &std::fs::Metadata) -> bool {
    meta.is_file() && file::executable(file::attributes(meta))
}

/// The content of `files`, whose state is `seen`, without reading one when `prior` saw the same.
pub(super) fn look(
    root: &Path,
    (files, state): (&BTreeSet<String>, &Seen),
    prior: Option<&Files>,
) -> Result<Files, String> {
    let seen = state.digest.clone();
    if let Some(prior) = prior.filter(|prior| seen.is_some() && prior.seen == seen) {
        return Ok(prior.clone());
    }
    let files: Vec<_> = files.iter().zip(&state.executable).collect();
    let digest = |(path, runs): &(&String, &bool)| {
        let mut hash = Sha256::new_with_prefix([u8::from(**runs)]);
        feed_content(&mut hash, &root.join(path)).map_err(|why| told(path, &why))?;
        Ok(((*path).clone(), hex::encode(hash.finalize())))
    };
    let each = on_threads((&files, READ), digest)?.into_iter().collect();
    Ok(Files { each, seen })
}

impl Files {
    /// The content that counts for whoever names the block and reads `reads` itself: the files
    /// that these name, or all of them when they name none.
    pub(crate) fn content(&self, reads: &[Pattern]) -> String {
        let mut hash = Sha256::new();
        for (path, digest) in self.counted(reads) {
            feed(&mut hash, path.as_bytes());
            feed(&mut hash, digest.as_bytes());
        }
        hex::encode(hash.finalize())
    }

    /// Whether `reads` name one of the files.
    pub(crate) fn named(&self, reads: &[Pattern]) -> bool {
        let named = holds(reads);
        self.each.keys().any(|path| named(path))
    }

    /// The files that count for whoever reads `reads`, each with its content.
    pub(crate) fn counted(&self, reads: &[Pattern]) -> impl Iterator<Item = (&String, &String)> {
        let part = self.named(reads);
        let named = holds(reads);
        self.each
            .iter()
            .filter(move |(path, _)| !part || named(path))
    }
}

fn holds(reads: &[Pattern]) -> impl Fn(&str) -> bool + use<> {
    let set = Chosen::new(reads, "reads", &mut Vec::new());
    move |path| set.as_ref().is_some_and(|set| set.holds(path))
}

fn feed(hash: &mut Sha256, part: &[u8]) {
    hash.update((part.len() as u64).to_le_bytes());
    hash.update(part);
}

fn feed_content(hash: &mut Sha256, path: &Path) -> std::io::Result<()> {
    if path.symlink_metadata()?.is_symlink() {
        let to = std::fs::read_link(path)?;
        feed(hash, to.as_os_str().as_encoded_bytes());
        if !path.exists() || path.is_dir() {
            return Ok(());
        }
    }
    let mut file = std::fs::File::open(path)?;
    let mut own = Sha256::new();
    let mut part = vec![0; 64 << 10];
    loop {
        match file.read(&mut part)? {
            0 => break,
            read => own.update(&part[..read]),
        }
    }
    hash.update(own.finalize());
    Ok(())
}

/// Adds what the file system says of a file, and gives the time of its last change of any kind. A
/// system that keeps no such time says that the file changed just now.
fn feed_state(hash: &mut Sha256, path: &str, meta: &std::fs::Metadata) -> (i64, i64) {
    let (written, changed) = (file::modified(meta), file::changed(meta));
    feed(hash, path.as_bytes());
    hash.update(meta.len().to_le_bytes());
    hash.update(file::attributes(meta).to_le_bytes());
    for (seconds, rest) in [Some(written), changed].into_iter().flatten() {
        hash.update(seconds.to_le_bytes());
        hash.update(rest.to_le_bytes());
    }
    changed.map_or((i64::MAX, 0), |changed| changed.max(written))
}
