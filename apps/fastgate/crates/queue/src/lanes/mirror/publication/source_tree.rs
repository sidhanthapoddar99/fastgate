use super::directory::{ROOT_INODE, inode};
use super::freeze::{Data, FrozenTree};
use crate::lanes::mirror::digest::DigestIndex;
use crate::lanes::mirror::manifest::{Entry, MirrorManifest};
use fuser::{FileAttr, FileType, INodeNo};
use rustix::fs::{self, MemfdFlags, SealFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const MAX_ARCHIVES: usize = 64;

#[derive(Clone)]
pub(super) struct FileRegion {
    pub archive: Arc<Archive>,
    pub offset: u64,
    pub len: u64,
}

pub(super) struct Archive {
    id: u64,
    size: u64,
    pub file: File,
}

pub(super) enum Stored {
    Directory,
    File(FileRegion),
    Link(PathBuf),
}

pub(super) struct Node {
    facts: Option<[u8; 32]>,
    pub attr: FileAttr,
    pub data: Stored,
    pub parent: u64,
    pub children: BTreeMap<OsString, u64>,
}

pub(super) struct SourceTree {
    paths: BTreeMap<PathBuf, u64>,
    nodes: BTreeMap<u64, Node>,
    digest: DigestIndex,
    next_archive: u64,
    archives: BTreeMap<u64, usize>,
    retained: u64,
    latest_stamp: SystemTime,
    pub links: bool,
}

impl SourceTree {
    pub fn from_frozen(frozen: FrozenTree, manifest: &MirrorManifest) -> io::Result<Self> {
        let mut tree = Self {
            paths: BTreeMap::new(),
            nodes: BTreeMap::new(),
            digest: DigestIndex::default(),
            next_archive: 1,
            archives: BTreeMap::new(),
            retained: 0,
            latest_stamp: std::time::UNIX_EPOCH,
            links: false,
        };
        let archive = Arc::new(Archive {
            id: 0,
            size: frozen.archive.metadata()?.len(),
            file: frozen.archive,
        });
        for node in frozen.nodes {
            let facts = if node.path.as_os_str().is_empty() {
                manifest
                    .root_mode
                    .map(|mode| Entry::DirectoryMode(mode).digest())
            } else {
                manifest.entries.get(&node.path).map(Entry::digest)
            };
            let data = match node.data {
                Data::Directory => Stored::Directory,
                Data::Link(path) => {
                    tree.links = true;
                    Stored::Link(path)
                }
                Data::File(file) => Stored::File(FileRegion {
                    archive: Arc::clone(&archive),
                    offset: file.offset,
                    len: file.len,
                }),
            };
            tree.put_node(node.path, data, node.mode, node.mtime, facts)?;
        }
        Ok(tree)
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        self.retained
    }

    pub fn node(&self, id: u64) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.paths.keys().skip(1).map(PathBuf::as_path)
    }

    pub fn regular_mtime(&self, path: &Path) -> Option<SystemTime> {
        let node = self.node(*self.paths.get(path)?)?;
        matches!(node.data, Stored::File(_)).then_some(node.attr.mtime)
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest.digest()
    }

    pub fn retained(&self) -> u64 {
        self.retained
    }

    pub fn valid_stamp(&self, stamp: SystemTime) -> bool {
        stamp > self.latest_stamp && stamp <= SystemTime::now()
    }

    fn put_node(
        &mut self,
        path: PathBuf,
        data: Stored,
        mode: u16,
        stamp: SystemTime,
        facts: Option<[u8; 32]>,
    ) -> io::Result<()> {
        let parent = match path.parent() {
            Some(parent) => *self.paths.get(parent).ok_or(Errno::STALE)?,
            None => ROOT_INODE,
        };
        let id = inode(&path, facts)?;
        self.replace_path(&path, parent, id, facts)?;
        let attr = attributes(id, &data, mode, stamp);
        if let Some(facts) = facts {
            self.digest.put(&path, &facts)?;
        }
        self.reserve_bytes(&data)?;
        self.latest_stamp = self.latest_stamp.max(stamp);
        self.nodes.insert(
            id,
            Node {
                facts,
                attr,
                data,
                parent,
                children: BTreeMap::new(),
            },
        );
        Ok(())
    }

    fn replace_path(
        &mut self,
        path: &Path,
        parent: u64,
        id: u64,
        facts: Option<[u8; 32]>,
    ) -> io::Result<()> {
        let previous = self.paths.get(path).copied();
        if let Some(node) = self.nodes.get(&id)
            && (previous != Some(id) || node.facts != facts)
        {
            return Err(Errno::EXIST.into());
        }
        if let Some(previous) = previous {
            let old = self.nodes.get(&previous).ok_or(Errno::STALE)?;
            if !matches!(old.data, Stored::File(_)) || !old.children.is_empty() {
                return Err(Errno::INVAL.into());
            }
            let old = self.nodes.remove(&previous).ok_or(Errno::STALE)?;
            self.release_bytes(&old.data)?;
        }
        if let Some(name) = path.file_name() {
            let dir = self.nodes.get_mut(&parent).ok_or(Errno::STALE)?;
            if !matches!(dir.data, Stored::Directory) {
                return Err(Errno::NOTDIR.into());
            }
            dir.children.insert(name.to_owned(), id);
        }
        self.paths.insert(path.to_owned(), id);
        Ok(())
    }

    pub fn remove(&mut self, path: &Path) -> io::Result<()> {
        let id = *self.paths.get(path).ok_or(Errno::STALE)?;
        if !matches!(self.node(id).map(|node| &node.data), Some(Stored::File(_))) {
            return Err(Errno::INVAL.into());
        }
        self.remove_node(path, id)?;
        for parent in path
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            let id = *self.paths.get(parent).ok_or(Errno::STALE)?;
            if !self.node(id).ok_or(Errno::STALE)?.children.is_empty() {
                break;
            }
            self.remove_node(parent, id)?;
        }
        Ok(())
    }

    fn remove_node(&mut self, path: &Path, id: u64) -> io::Result<()> {
        let node = self.nodes.remove(&id).ok_or(Errno::STALE)?;
        let name = path.file_name().ok_or(Errno::INVAL)?;
        let parent = self.nodes.get_mut(&node.parent).ok_or(Errno::STALE)?;
        parent.children.remove(name).ok_or(Errno::STALE)?;
        self.paths.remove(path);
        self.digest.remove(path)?;
        self.release_bytes(&node.data)
    }

    pub fn pack<'a>(
        &mut self,
        files: impl Iterator<Item = (&'a Path, &'a [u8], bool)>,
        cap: u64,
    ) -> io::Result<FileBatch> {
        if self.retained > cap {
            return Err(Errno::FBIG.into());
        }
        let mut files = files.peekable();
        if self.archives.len() >= MAX_ARCHIVES && files.peek().is_some() {
            return Err(Errno::FBIG.into());
        }
        let memfd = fs::memfd_create(
            c"fast-gate-source-delta",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        let mut file = File::from(memfd);
        let mut batch = Vec::new();
        let mut size = 0u64;
        for (path, bytes, executable) in files {
            let len = bytes.len() as u64;
            let end = size.checked_add(len).ok_or(Errno::FBIG)?;
            if self
                .retained
                .checked_add(end)
                .filter(|total| *total <= cap)
                .is_none()
            {
                return Err(Errno::FBIG.into());
            }
            file.write_all(bytes)?;
            let digest = Sha256::digest(bytes).into();
            let mode = if executable { 0o755 } else { 0o644 };
            let facts = Entry::File {
                digest,
                size: len,
                mode: u32::from(mode),
            }
            .digest();
            batch.push(BatchEntry {
                path: path.to_owned(),
                offset: size,
                len,
                mode,
                facts,
            });
            size = end;
        }
        fs::fcntl_add_seals(
            &file,
            SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        let id = self.next_archive;
        self.next_archive = id.checked_add(1).ok_or(Errno::OVERFLOW)?;
        Ok(FileBatch {
            archive: Arc::new(Archive { id, size, file }),
            entries: batch,
        })
    }

    pub fn add_batch(&mut self, batch: FileBatch, stamp: SystemTime) -> io::Result<()> {
        for entry in batch.entries {
            self.ensure_parents(&entry.path, stamp)?;
            self.put_node(
                entry.path,
                Stored::File(FileRegion {
                    archive: Arc::clone(&batch.archive),
                    offset: entry.offset,
                    len: entry.len,
                }),
                entry.mode,
                stamp,
                Some(entry.facts),
            )?;
        }
        Ok(())
    }

    fn ensure_parents(&mut self, path: &Path, stamp: SystemTime) -> io::Result<()> {
        let mut missing = Vec::new();
        for parent in path.ancestors().skip(1) {
            if self.paths.contains_key(parent) {
                break;
            }
            missing.push(parent);
        }
        for parent in missing.into_iter().rev() {
            self.put_node(
                parent.to_owned(),
                Stored::Directory,
                0o755,
                stamp,
                Some(Entry::Directory.digest()),
            )?;
        }
        Ok(())
    }

    fn reserve_bytes(&mut self, data: &Stored) -> io::Result<()> {
        if let Stored::File(region) = data {
            let refs = self.archives.entry(region.archive.id).or_default();
            if *refs == 0 {
                self.retained = self
                    .retained
                    .checked_add(region.archive.size)
                    .ok_or(Errno::OVERFLOW)?;
            }
            *refs += 1;
        }
        Ok(())
    }

    fn release_bytes(&mut self, data: &Stored) -> io::Result<()> {
        if let Stored::File(region) = data {
            let refs = self
                .archives
                .get_mut(&region.archive.id)
                .ok_or(Errno::STALE)?;
            *refs = refs.checked_sub(1).ok_or(Errno::STALE)?;
            if *refs == 0 {
                self.archives.remove(&region.archive.id);
                self.retained = self
                    .retained
                    .checked_sub(region.archive.size)
                    .ok_or(Errno::STALE)?;
            }
        }
        Ok(())
    }
}

pub(super) struct FileBatch {
    archive: Arc<Archive>,
    entries: Vec<BatchEntry>,
}

struct BatchEntry {
    path: PathBuf,
    offset: u64,
    len: u64,
    mode: u16,
    facts: [u8; 32],
}

fn attributes(id: u64, node: &Stored, mode: u16, stamp: SystemTime) -> FileAttr {
    let (kind, size) = match node {
        Stored::Directory => (FileType::Directory, 0),
        Stored::File(file) => (FileType::RegularFile, file.len),
        Stored::Link(target) => (
            FileType::Symlink,
            target.as_os_str().as_encoded_bytes().len() as u64,
        ),
    };
    FileAttr {
        ino: INodeNo(id),
        kind,
        size,
        blocks: size.div_ceil(512),
        perm: mode,
        nlink: if kind == FileType::Directory { 2 } else { 1 },
        uid: rustix::process::geteuid().as_raw(),
        gid: rustix::process::getegid().as_raw(),
        atime: stamp,
        mtime: stamp,
        ctime: stamp,
        crtime: stamp,
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::mirror::tests::fixture;
    use crate::lanes::mirror::{Mirror, Snapshot, Source};
    use std::ffi::OsStr;
    use std::num::NonZeroU64;

    #[test]
    fn directory_projection_rejects_inode_collisions() {
        let (temp, lane, mut pins, owner) = fixture();
        let generation = pins.begin_write(owner).unwrap();
        let parent = File::open(temp.path()).unwrap();
        let mut mirror = Mirror::create_unclaimed(lane, parent, OsStr::new("stage")).unwrap();
        let source = Snapshot::new([(
            "base".into(),
            Source::File {
                bytes: b"A",
                executable: false,
            },
        )])
        .unwrap();
        mirror.prepare(&generation, &source).unwrap();
        let mut frozen = mirror.freeze_source(&generation, NonZeroU64::MIN).unwrap();
        let tree = Arc::get_mut(&mut frozen).unwrap();
        let name = Path::new("base");
        let id = tree.paths[name];
        let facts = tree.nodes[&id].facts;
        for (path, incoming) in [(Path::new("other"), facts), (name, Some([0; 32]))] {
            let err = tree
                .replace_path(path, ROOT_INODE, id, incoming)
                .unwrap_err();
            assert_eq!(err.raw_os_error(), Some(Errno::EXIST.raw_os_error()));
        }
        assert_eq!(tree.nodes[&id].facts, facts);
        assert_eq!(
            tree.nodes[&ROOT_INODE].children[&OsString::from("base")],
            id
        );
        assert!(!tree.paths.contains_key(Path::new("other")));
    }
}
