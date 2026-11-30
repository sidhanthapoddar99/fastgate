use super::source_tree::{SourceTree, Stored};
use fuser::{
    Errno, FileHandle, FileType, Filesystem, FopenFlags, INodeNo, InitFlags, KernelConfig,
    LockOwner, OpenAccMode, OpenFlags, ReplyAttr, ReplyData, ReplyDirectory, ReplyEntry, ReplyOpen,
    Request,
};
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use std::time::Duration;

const TTL: Duration = Duration::from_secs(60);

pub(super) struct ReadOnlySource {
    tree: Arc<SourceTree>,
    no_open: bool,
    no_opendir: bool,
}

impl ReadOnlySource {
    pub fn new(tree: Arc<SourceTree>) -> Self {
        Self {
            tree,
            no_open: false,
            no_opendir: false,
        }
    }
}

impl Filesystem for ReadOnlySource {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        self.no_open = config
            .add_capabilities(InitFlags::FUSE_NO_OPEN_SUPPORT)
            .is_ok();
        self.no_opendir = config
            .add_capabilities(InitFlags::FUSE_NO_OPENDIR_SUPPORT)
            .is_ok();
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let node = self
            .tree
            .node(u64::from(parent))
            .and_then(|dir| dir.children.get(name))
            .and_then(|&ino| self.tree.node(ino));
        match node {
            Some(node) => reply.entry(&TTL, &node.attr, fuser::Generation(0)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.tree.node(u64::from(ino)) {
            Some(node) => reply.attr(&TTL, &node.attr),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        match self.tree.node(u64::from(ino)).map(|node| &node.data) {
            Some(Stored::Link(target)) => reply.data(target.as_os_str().as_encoded_bytes()),
            _ => reply.error(Errno::EINVAL),
        }
    }

    fn open(
        &self,
        _req: &Request,
        _ino: INodeNo,
        flags: OpenFlags,
        _kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        if flags.acc_mode() != OpenAccMode::O_RDONLY {
            reply.error(Errno::EROFS);
        } else if self.no_open {
            reply.error(Errno::ENOSYS);
        } else {
            reply.opened(FileHandle(0), FopenFlags::FOPEN_KEEP_CACHE);
        }
    }

    fn opendir(&self, _req: &Request, _ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        if self.no_opendir {
            reply.error(Errno::ENOSYS);
        } else {
            reply.opened(
                FileHandle(0),
                FopenFlags::FOPEN_KEEP_CACHE | FopenFlags::FOPEN_CACHE_DIR,
            );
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
        let Some(Stored::File(file)) = self.tree.node(u64::from(ino)).map(|node| &node.data) else {
            reply.error(Errno::ENOENT);
            return;
        };
        let available = file.len.saturating_sub(offset).min(u64::from(size));
        if available == 0 {
            reply.data(&[]);
            return;
        }
        let mut bytes = vec![0; available as usize];
        match file
            .archive
            .file
            .read_exact_at(&mut bytes, file.offset + offset)
        {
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
            .tree
            .node(u64::from(ino))
            .filter(|node| node.attr.kind == FileType::Directory)
        else {
            reply.error(Errno::ENOTDIR);
            return;
        };
        let Ok(index) = usize::try_from(offset) else {
            reply.error(Errno::EINVAL);
            return;
        };
        if index > node.children.len() + 2 {
            reply.error(Errno::EINVAL);
            return;
        }
        let dots = [
            (ino, FileType::Directory, OsStr::new(".")),
            (INodeNo(node.parent), FileType::Directory, OsStr::new("..")),
        ];
        let children = node.children.iter().map(|(name, &ino)| {
            self.tree
                .node(ino)
                .map(|child| (INodeNo(ino), child.attr.kind, name.as_os_str()))
        });
        for (index, entry) in dots
            .into_iter()
            .map(Some)
            .chain(children)
            .enumerate()
            .skip(index)
        {
            let Some((ino, kind, name)) = entry else {
                reply.error(Errno::EIO);
                return;
            };
            if reply.add(ino, (index + 1) as u64, kind, name) {
                break;
            }
        }
        reply.ok();
    }
}
