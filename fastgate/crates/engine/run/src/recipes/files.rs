//! The files that globs name below the project, and what is in them.

use super::record::Files;
use fastgate_base::fs::file;
use fastgate_base::hex;
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::{Chosen, taken};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

/// The most entries that one look goes over.
const MOST: usize = 200_000;

/// Whether a walk enters a folder that holds a tool's cache, such as `node_modules`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Caches {
    /// Only one that a glob names itself, because no person writes what lies there.
    Pass,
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
                self.add(path);
                return Ok(());
            }
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(why) => return Err(told(why)),
        };
        if !kind.is_dir() {
            self.add(path);
            return Ok(());
        }
        let real = fastgate_base::path::canonical(&full).map_err(told)?;
        if self.above.contains(&real) {
            return Ok(());
        }
        self.above.push(real);
        for entry in std::fs::read_dir(&full).map_err(told)? {
            self.entry(path, &entry.map_err(told)?)?;
        }
        self.above.pop();
        Ok(())
    }

    /// One entry of the folder `path`.
    fn entry(&mut self, path: &str, entry: &std::fs::DirEntry) -> Result<(), String> {
        self.visited += 1;
        if self.visited > MOST {
            return Err(format!(
                "`{path}` and what else it names hold more than {MOST} files"
            ));
        }
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| format!("`{path}` holds a name that is no text"))?;
        if self.passes(name, &entry.path()) {
            return Ok(());
        }
        match path.is_empty() {
            true => self.enter(name),
            false => self.enter(&format!("{path}/{name}")),
        }
    }

    fn passes(&self, name: &str, path: &Path) -> bool {
        name == ".git"
            || self.caches == Caches::Pass
                && (name == "node_modules"
                    || fastgate_cache::outputs::cache_name(name)
                    || path.is_dir() && fastgate_cache::outputs::tagged(path))
    }

    fn add(&mut self, path: &str) {
        if self.set.as_ref().is_none_or(|set| set.holds(path)) {
            self.found.insert(path.to_owned());
        }
    }
}

/// The content of `files`, without reading one when all their sizes and times are those of `prior`.
pub(super) fn look(
    root: &Path,
    files: &BTreeSet<String>,
    prior: Option<&Files>,
) -> Result<Files, String> {
    let told = |path: &str, why: std::io::Error| format!("`{path}` could not be read: {why}");
    let quiet = file::quiet_before(SystemTime::now());
    let mut hash = Sha256::new();
    let mut steady = true;
    for path in files {
        let full = root.join(path);
        let meta = full.symlink_metadata().map_err(|why| told(path, why))?;
        steady &= feed_state(&mut hash, path, &meta) < quiet;
        if meta.is_symlink()
            && let Ok(behind) = full.metadata()
        {
            steady &= feed_state(&mut hash, path, &behind) < quiet;
        }
    }
    let seen = steady.then(|| hex::encode(hash.finalize()));
    if let Some(prior) = prior.filter(|prior| seen.is_some() && prior.seen == seen) {
        return Ok(prior.clone());
    }
    let digest = |path: &String| {
        let mut hash = Sha256::new();
        feed_content(&mut hash, &root.join(path)).map_err(|why| told(path, why))?;
        Ok((path.clone(), hex::encode(hash.finalize())))
    };
    let each = files.iter().map(digest).collect::<Result<_, String>>()?;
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
        if !path.exists() {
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

/// The times and sizes of `paths` as the file system says them. Between two equal ones nobody
/// wrote a file, but for a second write within one tick of its clock.
pub(super) fn revision<'p>(root: &Path, paths: impl Iterator<Item = &'p Path>) -> [u8; 32] {
    let mut hash = Sha256::new();
    for path in paths {
        let full = root.join(path);
        let name = path.to_string_lossy();
        for meta in [full.symlink_metadata(), full.metadata()] {
            match meta {
                Ok(meta) => _ = feed_state(&mut hash, &name, &meta),
                Err(_) => feed(&mut hash, b"none"),
            }
        }
    }
    hash.finalize().into()
}
