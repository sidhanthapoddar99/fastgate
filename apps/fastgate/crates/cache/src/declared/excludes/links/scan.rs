//! Walk managed dependency directories using the kernel's directory entry types.

use super::{
    dangling, internal, private, refusal,
    revision::{Revision, StoreRevision, verify_consulted},
    unreadable,
};
use crate::{
    Unkeyable,
    declared::excludes::{Store, merge_evidence},
};
use fastgate_observe::{
    ordinary::{InputStamp, declared_live_link},
    probe,
};
use rustix::fs::{FileType, Mode, OFlags, RawDir, open};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    mem::MaybeUninit,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::Instant,
};

const MAX_ENTRIES: usize = 100_000;
const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::declared) enum StorePurpose {
    Key,
    Discover,
}

impl StoreRevision {
    fn read(root: &Path, store: &Path, kind: Store) -> Result<Self, Unkeyable> {
        let path = root.join(store);
        let entry = path.symlink_metadata().map_err(|_| unreadable(store))?;
        let (alias, meta) = if entry.is_symlink() {
            (
                Some(Revision::from(&entry)),
                path.metadata()
                    .map_err(|error| unresolved_link(store, store, kind, &error))?,
            )
        } else {
            (None, entry)
        };
        if !meta.is_dir() {
            return Err(unreadable(store));
        }
        Ok(Self {
            directory: Revision::from(&meta),
            alias,
            consulted: BTreeMap::new(),
        })
    }
}

pub(in super::super) struct StoreScan {
    pub revision: StoreRevision,
    pub links: BTreeMap<PathBuf, InputStamp>,
    pub source_links: BTreeMap<PathBuf, PathBuf>,
    pub interpreters: BTreeSet<PathBuf>,
}

pub(in super::super) fn inspect(
    root: &Path,
    store: &Path,
    kind: Store,
    until: Instant,
    purpose: StorePurpose,
) -> Result<StoreScan, Unkeyable> {
    let revision = StoreRevision::read(root, store, kind)?;
    let real = root
        .join(store)
        .canonicalize()
        .map_err(|_| unreadable(store))?;
    let resolved = internal(root, &real).ok_or_else(|| outside(store))?;
    let mut scan = Scan {
        root,
        store,
        real: &real,
        kind,
        until,
        purpose,
        pending: vec![PathBuf::new()],
        entries_left: MAX_ENTRIES,
        result: StoreScan {
            revision,
            links: BTreeMap::new(),
            source_links: BTreeMap::new(),
            interpreters: BTreeSet::new(),
        },
    };
    if scan.result.revision.alias.is_some() {
        scan.result
            .source_links
            .insert(store.to_owned(), resolved.to_owned());
        if purpose == StorePurpose::Key {
            let stamp =
                declared_live_link(root, root.join(store), &real).map_err(|_| unreadable(store))?;
            scan.result
                .links
                .insert(store.to_owned(), stamp.relative_to(root));
        }
    }
    let mut buffer = [MaybeUninit::uninit(); 16 * 1024];
    while let Some(subdir) = scan.pending.pop() {
        scan.directory(&subdir, &mut buffer)?;
    }
    let now = StoreRevision::read(root, store, kind)?;
    if now.directory != scan.result.revision.directory || now.alias != scan.result.revision.alias {
        return Err(refusal(&format!(
            "dependency store {store:?} changed while it was scanned"
        )));
    }
    verify_consulted(&real, &scan.result.revision.consulted)?;
    Ok(scan.result)
}

struct Scan<'a> {
    root: &'a Path,
    store: &'a Path,
    real: &'a Path,
    kind: Store,
    until: Instant,
    purpose: StorePurpose,
    pending: Vec<PathBuf>,
    entries_left: usize,
    result: StoreScan,
}

impl Scan<'_> {
    fn directory(
        &mut self,
        subdir: &Path,
        buffer: &mut [MaybeUninit<u8>],
    ) -> Result<(), Unkeyable> {
        let dir = self.store.join(subdir);
        probe::remaining(self.until).map_err(|_| unreadable(&dir))?;
        let fd = open(self.real.join(subdir), DIRECTORY_FLAGS, Mode::empty())
            .map_err(|_| unreadable(&dir))?;
        let mut entries = RawDir::new(fd, buffer);
        while let Some(entry) = entries.next() {
            let entry = entry.map_err(|_| unreadable(&dir))?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            self.entries_left = self.entries_left.checked_sub(1).ok_or_else(|| {
                refusal(&format!(
                    "dependency store {:?} exceeded its scan limit",
                    self.store
                ))
            })?;
            probe::remaining(self.until).map_err(|_| unreadable(&dir))?;
            match entry.file_type() {
                FileType::Directory => self.pending.push(subdir.join(OsStr::from_bytes(name))),
                FileType::Symlink => self.link(dir.join(OsStr::from_bytes(name)))?,
                FileType::Unknown => {
                    return Err(refusal(&format!(
                        "dependency store {dir:?} did not supply directory entry types"
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn link(&mut self, link: PathBuf) -> Result<(), Unkeyable> {
        let checkout_path = self.root.join(&link);
        let resolution = checkout_path.canonicalize();
        if self.purpose == StorePurpose::Discover {
            if let Ok(resolved) = resolution {
                self.source(&link, &resolved);
            }
            return Ok(());
        }
        let resolved = match resolution {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let suffix = link.strip_prefix(self.store).expect("a scanned store link");
                let (stamp, consulted) =
                    dangling::stamp(self.real, suffix, checkout_path, self.until)
                        .map_err(|_| unresolved_link(self.store, &link, self.kind, &error))?;
                merge_evidence(&mut self.result.revision.consulted, consulted)?;
                self.result.links.insert(link, stamp.relative_to(self.root));
                return Ok(());
            }
            Err(_) => return Err(unreadable(&link)),
        };
        if !self.source(&link, &resolved) {
            if !self.interpreter(&link, &resolved) {
                return Err(outside(&link));
            }
            self.result.interpreters.insert(resolved.clone());
        }
        self.record_live(link, checkout_path, &resolved)?;
        Ok(())
    }

    fn record_live(
        &mut self,
        link: PathBuf,
        checkout_path: PathBuf,
        resolved: &Path,
    ) -> Result<(), Unkeyable> {
        let relative = link.strip_prefix(self.store).expect("a scanned store link");
        let meta = checkout_path
            .symlink_metadata()
            .map_err(|_| unreadable(&link))?;
        if !meta.is_symlink() {
            return Err(unreadable(&link));
        }
        let stamp = declared_live_link(self.root, checkout_path, resolved)
            .map_err(|_| unreadable(&link))?;
        self.result
            .revision
            .consulted
            .insert(relative.to_owned(), Revision::from(&meta));
        self.result.links.insert(link, stamp.relative_to(self.root));
        Ok(())
    }

    fn source(&mut self, link: &Path, resolved: &Path) -> bool {
        if let Some(target) = internal(self.root, resolved) {
            // The lockfile and this full scan cover paths inside the same managed store.
            if !resolved.starts_with(self.real) {
                self.result
                    .source_links
                    .insert(link.to_owned(), target.to_owned());
            }
            return true;
        }
        false
    }

    fn interpreter(&self, link: &Path, resolved: &Path) -> bool {
        matches!(self.kind, Store::Python)
            && link.strip_prefix(self.store).ok().is_some_and(python_bin)
            && !private(resolved)
            && resolved
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
    }
}

fn unresolved_link(store: &Path, link: &Path, kind: Store, error: &std::io::Error) -> Unkeyable {
    if error.kind() != std::io::ErrorKind::NotFound {
        return unreadable(link);
    }
    let install = match kind {
        Store::JavaScript => "Rerun the package manager's frozen install.",
        Store::Python => "Recreate the environment from its lockfile.",
    };
    refusal(&format!(
        "dependency store {store:?} has a broken link at {link:?}. {install}"
    ))
}

fn python_bin(path: &Path) -> bool {
    path.parent() == Some(Path::new("bin"))
        && path
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(|name| name.strip_prefix("python"))
            .is_some_and(|version| {
                version.is_empty()
                    || version.split('.').all(|part| {
                        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                    })
            })
}

fn outside(link: &Path) -> Unkeyable {
    refusal(&format!(
        "dependency link {link:?} resolves outside the declared project or to a private path"
    ))
}
