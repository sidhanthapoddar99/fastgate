//! Bind native inventory paths to the identity of the file and every link used to reach it.

pub use super::recent::FifoProbe;
use super::recent::{Ancestors, Roots, Window};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

const MAX_FILES: usize = 20_000;
const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINKS: usize = 40;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct FileReceipt {
    files: BTreeMap<String, Stamp>,
    roots: Roots,
    ancestors: Ancestors,
    window: Option<Window>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
enum Kind {
    File,
    Directory,
    Missing,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Stamp {
    kind: Kind,
    digest: [u8; 32],
}

impl FileReceipt {
    pub fn take<'a>(paths: impl IntoIterator<Item = &'a str>) -> io::Result<Self> {
        Self::take_paths(paths, [], [])
    }

    pub(crate) fn take_paths<'a>(
        files: impl IntoIterator<Item = &'a str>,
        directories: impl IntoIterator<Item = &'a str>,
        missing: impl IntoIterator<Item = &'a str>,
    ) -> io::Result<Self> {
        let mut receipt = Self::default();
        let mut bytes = 0;
        for (name, kind) in files
            .into_iter()
            .map(|name| (name, Kind::File))
            .chain(directories.into_iter().map(|name| (name, Kind::Directory)))
            .chain(missing.into_iter().map(|name| (name, Kind::Missing)))
        {
            bytes += name.len();
            if bytes > MAX_PATH_BYTES || receipt.files.len() >= MAX_FILES {
                return Err(invalid("too many native inputs to verify"));
            }
            if !receipt.files.contains_key(name) {
                let digest = identify(Path::new(name), kind)?;
                receipt
                    .files
                    .insert(name.to_owned(), Stamp { kind, digest });
            }
        }
        Ok(receipt)
    }

    pub fn verify(&self) -> io::Result<()> {
        if self.files.len() > MAX_FILES
            || self.files.keys().map(String::len).sum::<usize>() > MAX_PATH_BYTES
        {
            return Err(invalid("too many native inputs to verify"));
        }
        for (name, stamp) in &self.files {
            if identify(Path::new(name), stamp.kind)? != stamp.digest {
                return Err(super::recent::changed(
                    "a native input changed after it was observed",
                ));
            }
        }
        Ok(())
    }

    pub fn verify_publication(&self) -> io::Result<()> {
        if self.publication_has_fifo()? {
            return Err(invalid(
                "a native input root contains a FIFO without an open proof",
            ));
        }
        Ok(())
    }

    /// Verifies the publication window and identifies incidental FIFO leaves so the caller
    /// can require an independent open proof.
    pub fn publication_has_fifo(&self) -> io::Result<bool> {
        self.verify()?;
        if let Some(window) = &self.window {
            self.ancestors.verify(window)?;
            return window.verify(&self.roots);
        }
        Ok(false)
    }

    /// Stable across checks of the same files. The observation window is verified separately.
    pub fn input_identity(&self) -> io::Result<[u8; 32]> {
        let files = serde_json::to_vec(&(&self.files, &self.roots, &self.ancestors))
            .map_err(io::Error::other)?;
        Ok(Sha256::digest(files).into())
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.window.is_none()
    }
}

/// Receipts from checks running in parallel, accumulated without replacing an earlier observation.
#[derive(Default)]
pub struct FileReceipts(Mutex<FileReceipt>);

impl FileReceipts {
    /// Check the accumulated receipt while the owning lane still holds its checkout lock.
    pub fn verify_publication(&self) -> io::Result<()> {
        self.0
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?
            .verify_publication()
    }

    /// Checks the receipt window and reports incidental FIFOs separately from verification errors.
    pub fn publication_has_fifo(&self) -> io::Result<bool> {
        self.0
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?
            .publication_has_fifo()
    }

    pub fn start_scan(
        &self,
        root: &Path,
        threads: usize,
        cargo_scratch: impl FnOnce() -> BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let mut roots = Roots::default();
        roots.tree(root.to_owned());
        let mut ancestors = Ancestors::default();
        ancestors.record(&roots)?;
        let window = Window::start(threads)?;
        roots.cargo_scratch = cargo_scratch();
        self.add(FileReceipt {
            roots,
            ancestors,
            window: Some(window),
            ..FileReceipt::default()
        })
    }

    pub(crate) fn observe_roots(&self, roots: Roots) -> io::Result<()> {
        let mut all = self
            .0
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?;
        all.ancestors.record(&roots)?;
        all.roots.add(roots);
        Ok(())
    }

    /// A legacy lookup must prove that its publication roots contain no FIFOs before it reads
    /// the verdict store. The ordinary publication window is checked again at retirement.
    pub fn legacy_can_reuse(&self) -> bool {
        self.0.lock().ok().and_then(|receipt| {
            receipt.window.as_ref()?;
            receipt.publication_has_fifo().ok()
        }) == Some(false)
    }

    /// A per-check view of the existing pre-launch scan cutoff.
    pub fn fifo_probe(&self) -> Option<FifoProbe> {
        self.0.lock().ok()?.window.as_ref().map(FifoProbe::new)
    }

    pub fn add(&self, receipt: FileReceipt) -> io::Result<()> {
        let mut all = self
            .0
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?;
        if receipt
            .files
            .iter()
            .any(|(name, stamp)| all.files.get(name).is_some_and(|first| first != stamp))
        {
            return Err(invalid(
                "native checks observed different versions of one input",
            ));
        }
        if all.files.len().saturating_add(receipt.files.len()) > MAX_FILES
            || all
                .files
                .keys()
                .chain(receipt.files.keys())
                .map(String::len)
                .sum::<usize>()
                > MAX_PATH_BYTES
        {
            return Err(invalid("too many native inputs to verify"));
        }
        if all.window.is_some() && receipt.window.is_some() {
            return Err(invalid("native checks supplied two scan windows"));
        }
        if let Some(window) = receipt.window {
            all.window = Some(window);
        }
        all.ancestors.add(receipt.ancestors)?;
        all.roots.add(receipt.roots);
        all.files.extend(receipt.files);
        Ok(())
    }

    pub fn finish(self) -> io::Result<FileReceipt> {
        self.0
            .into_inner()
            .map_err(|_| invalid("native input receipts were interrupted"))
    }
}

fn identify(name: &Path, kind: Kind) -> io::Result<[u8; 32]> {
    if !name.is_absolute()
        || name.as_os_str().len() > 4096
        || name.components().any(|part| part == Component::ParentDir)
    {
        return Err(invalid("an invalid native input path"));
    }
    let mut at = PathBuf::from("/");
    let mut remaining: VecDeque<_> = parts(name).collect();
    let mut digest = Sha256::new();
    let mut links = 0;
    while let Some(part) = remaining.pop_front() {
        if part == ".." {
            at.pop();
            continue;
        }
        at.push(part);
        let metadata = match at.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if kind == Kind::Missing && error.kind() == io::ErrorKind::NotFound => {
                digest.update(at.as_os_str().as_encoded_bytes());
                return Ok(digest.finalize().into());
            }
            Err(error) => return Err(error),
        };
        digest.update(metadata.dev().to_le_bytes());
        digest.update(metadata.ino().to_le_bytes());
        digest.update(metadata.mode().to_le_bytes());
        if metadata.is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(invalid("too many links in a native input path"));
            }
            let target = at.read_link()?;
            if stamp(&metadata) != stamp(&at.symlink_metadata()?) {
                return Err(invalid("a native input link changed during resolution"));
            }
            for number in stamp(&metadata) {
                digest.update(number.to_le_bytes());
            }
            let bytes = target.as_os_str().as_encoded_bytes();
            digest.update(bytes.len().to_le_bytes());
            digest.update(bytes);
            at.pop();
            if target.is_absolute() {
                at = PathBuf::from("/");
            }
            for part in parts(&target).rev() {
                remaining.push_front(part);
            }
        } else if remaining.is_empty() {
            if !(kind == Kind::File && metadata.is_file()
                || kind == Kind::Directory && metadata.is_dir())
            {
                return Err(invalid("a native input has the wrong file type"));
            }
            for number in stamp(&metadata) {
                digest.update(number.to_le_bytes());
            }
            return Ok(digest.finalize().into());
        } else if !metadata.is_dir() {
            return Err(invalid("a native input is not a regular file"));
        }
    }
    Err(invalid("a native input did not resolve to a regular file"))
}

fn parts(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components().filter_map(|part| match part {
        Component::Normal(s) => Some(s.to_owned()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    })
}

fn stamp(meta: &Metadata) -> [u64; 8] {
    [
        meta.dev(),
        meta.ino(),
        u64::from(meta.mode()),
        meta.size(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ]
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}
