use super::freeze::{Data, FrozenNode, FrozenTree};
use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, INodeNo, LockOwner, OpenFlags, ReplyAttr,
    ReplyData, ReplyDirectory, ReplyEntry, Request,
};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::time::Duration;

const TTL: Duration = Duration::from_secs(60);

struct Node {
    attr: FileAttr,
    data: Data,
    parent: INodeNo,
    children: BTreeMap<OsString, INodeNo>,
}

pub(super) struct ReadOnlySource {
    nodes: Vec<Node>,
    archive: File,
}

impl ReadOnlySource {
    pub fn new(tree: FrozenTree) -> io::Result<Self> {
        let mut ids = BTreeMap::new();
        let mut nodes: Vec<Node> = Vec::with_capacity(tree.nodes.len());
        for (index, frozen) in tree.nodes.into_iter().enumerate() {
            let ino = INodeNo((index + 1) as u64);
            let parent = if index == 0 {
                ino
            } else {
                let parent = frozen.path.parent().ok_or(rustix::io::Errno::INVAL)?;
                *ids.get(parent).ok_or(rustix::io::Errno::INVAL)?
            };
            if let Some(name) = frozen.path.file_name() {
                nodes[u64::from(parent) as usize - 1]
                    .children
                    .insert(name.to_owned(), ino);
            }
            let attr = attributes(&frozen, ino);
            ids.insert(frozen.path, ino);
            nodes.push(Node {
                attr,
                data: frozen.data,
                parent,
                children: BTreeMap::new(),
            });
        }
        Ok(Self {
            nodes,
            archive: tree.archive,
        })
    }

    fn node(&self, ino: INodeNo) -> Option<&Node> {
        let index = usize::try_from(u64::from(ino)).ok()?.checked_sub(1)?;
        self.nodes.get(index)
    }
}

fn attributes(node: &FrozenNode, ino: INodeNo) -> FileAttr {
    let (kind, size) = match &node.data {
        Data::Directory => (FileType::Directory, 0),
        Data::File(file) => (FileType::RegularFile, file.len),
        Data::Link(target) => (
            FileType::Symlink,
            target.as_os_str().as_encoded_bytes().len() as u64,
        ),
    };
    FileAttr {
        ino,
        kind,
        size,
        blocks: size.div_ceil(512),
        perm: node.mode,
        nlink: if kind == FileType::Directory { 2 } else { 1 },
        uid: rustix::process::geteuid().as_raw(),
        gid: rustix::process::getegid().as_raw(),
        atime: node.mtime,
        mtime: node.mtime,
        ctime: node.mtime,
        crtime: node.mtime,
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

impl Filesystem for ReadOnlySource {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let node = self
            .node(parent)
            .and_then(|dir| dir.children.get(name))
            .and_then(|&ino| self.node(ino));
        match node {
            Some(node) => reply.entry(&TTL, &node.attr, fuser::Generation(0)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.node(ino) {
            Some(node) => reply.attr(&TTL, &node.attr),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        match self.node(ino).map(|node| &node.data) {
            Some(Data::Link(target)) => reply.data(target.as_os_str().as_encoded_bytes()),
            _ => reply.error(Errno::EINVAL),
        }
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let Some(Data::File(file)) = self.node(ino).map(|node| &node.data) else {
            reply.error(Errno::ENOENT);
            return;
        };
        let available = file.len.saturating_sub(offset).min(u64::from(size));
        if available == 0 {
            reply.data(&[]);
            return;
        }
        let mut bytes = vec![0; available as usize];
        match self.archive.read_exact_at(&mut bytes, file.offset + offset) {
            Ok(()) => reply.data(&bytes),
            Err(_) => reply.error(Errno::EIO),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Some(node) = self
            .node(ino)
            .filter(|node| node.attr.kind == FileType::Directory)
        else {
            reply.error(Errno::ENOTDIR);
            return;
        };
        let dots = [
            (ino, FileType::Directory, OsStr::new(".")),
            (node.parent, FileType::Directory, OsStr::new("..")),
        ];
        let children = node.children.iter().map(|(name, &ino)| {
            (
                ino,
                self.nodes[u64::from(ino) as usize - 1].attr.kind,
                name.as_os_str(),
            )
        });
        for (index, (ino, kind, name)) in dots
            .into_iter()
            .chain(children)
            .enumerate()
            .skip(offset as usize)
        {
            if reply.add(ino, (index + 1) as u64, kind, name) {
                break;
            }
        }
        reply.ok();
    }
}
