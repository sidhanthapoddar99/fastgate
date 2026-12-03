//! Resolves a path below a root one component at a time, as the kernel does, and says what each
//! step met: the folders walked through, each link crossed with its raw target, and where the
//! lookup ended or failed with its errno.

mod outcome;

pub use outcome::{End, LastLink, Resolution, Step};

use crate::root::{HANDLE, link_target, open_below};
use crate::{Kind, Refused, Root, Stamp};
use fastgate_tree::forbidden;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::io::Errno;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The kernel's limit on links followed in one lookup, after which it fails with `ELOOP`.
const MAX_HOPS: u32 = 40;

impl Root {
    /// Resolves `path`, relative to this root, one component at a time. Every name, the names in
    /// link targets included, is checked against the forbidden-name rule before it is looked up.
    pub fn resolve(&self, path: &Path, last: LastLink) -> Resolution {
        self.resolve_after(path, last, 0)
    }

    /// Resolves `path` as the rest of a lookup that left another root after following `hops`
    /// links, the count its [`End::Escaped`] gave, so the kernel's limit on links holds across
    /// both roots.
    pub fn resolve_after(&self, path: &Path, last: LastLink, hops: u32) -> Resolution {
        self.resolve_with(path, last, hops, false)
    }

    /// Resolves a lookup leg for a caller that can pin the next mount itself.
    pub fn resolve_mount_after(&self, path: &Path, last: LastLink, hops: u32) -> Resolution {
        self.resolve_with(path, last, hops, true)
    }

    fn resolve_with(
        &self,
        path: &Path,
        last: LastLink,
        hops: u32,
        split_mounts: bool,
    ) -> Resolution {
        let mut walk = Walk {
            root: self,
            folders: Vec::new(),
            rest: components(path.as_os_str().as_bytes()),
            steps: Vec::new(),
            hops,
            split_mounts,
        };
        let end = if path.is_absolute() {
            End::Refused {
                label: PathBuf::new(),
                why: Refused::NotALabel,
            }
        } else {
            walk.run(last)
        };
        Resolution {
            steps: walk.steps,
            end,
        }
    }
}

struct Folder {
    label: Vec<u8>,
    fd: OwnedFd,
    is_dir: bool,
}

struct Walk<'r> {
    root: &'r Root,
    folders: Vec<Folder>,
    rest: VecDeque<Vec<u8>>,
    steps: Vec<Step>,
    hops: u32,
    split_mounts: bool,
}

impl Walk<'_> {
    fn run(&mut self, last: LastLink) -> End {
        while let Some(name) = self.rest.pop_front() {
            let end = match name.as_slice() {
                SLASH | b"." | b".." if !self.in_folder() => Some(End::Missing {
                    label: path(self.label()),
                    errno: Errno::NOTDIR,
                }),
                SLASH => None,
                b"." => self.search(&name),
                b".." => self.search(&name).or_else(|| self.climb()),
                _ => self.enter(name, last),
            };
            if let Some(end) = end {
                return end;
            }
        }
        self.here()
    }

    fn enter(&mut self, name: Vec<u8>, last: LastLink) -> Option<End> {
        let label = self.child(&name);
        let refused = |why| {
            Some(End::Refused {
                label: path(&label),
                why,
            })
        };
        if forbidden(Path::new(OsStr::from_bytes(&name))) {
            return refused(Refused::Forbidden);
        }
        let fd = match self.open(&name) {
            Ok(fd) => fd,
            Err(Refused::Errno(errno)) => {
                return Some(End::Missing {
                    label: path(&label),
                    errno,
                });
            }
            Err(Refused::Crossed) if self.split_mounts => return Some(self.cross(label)),
            Err(why) => return refused(why),
        };
        let stamp = match Stamp::of_on(&fd, self.root.mount()) {
            Ok(stamp) => stamp,
            Err(why) => return refused(why),
        };
        let more = !self.rest.is_empty();
        match stamp.kind() {
            Kind::Link if more || last == LastLink::Follow => self.follow(label, stamp, &fd),
            _ if more => self.pass(label, stamp, fd),
            _ => Some(End::Found {
                label: path(&label),
                stamp,
            }),
        }
    }

    fn pass(&mut self, label: Vec<u8>, stamp: Stamp, fd: OwnedFd) -> Option<End> {
        self.steps.push(Step::Enter {
            label: path(&label),
            stamp,
        });
        let is_dir = stamp.kind() == Kind::Directory;
        self.folders.push(Folder { label, fd, is_dir });
        None
    }

    fn follow(&mut self, label: Vec<u8>, stamp: Stamp, link: &OwnedFd) -> Option<End> {
        self.hops += 1;
        if self.hops > MAX_HOPS {
            let errno = Errno::LOOP;
            return Some(End::Missing {
                label: path(&label),
                errno,
            });
        }
        let target = match link_target(link) {
            Ok(target) => target,
            Err(why) => {
                return Some(End::Refused {
                    label: path(&label),
                    why,
                });
            }
        };
        self.steps.push(Step::Link {
            label: path(&label),
            stamp,
            target: target.clone(),
        });
        if target.is_empty() {
            let errno = Errno::NOENT;
            return Some(End::Missing {
                label: path(&label),
                errno,
            });
        }
        if target.starts_with(b"/") {
            return Some(self.escape(PathBuf::from(OsStr::from_bytes(&target))));
        }
        for name in components(&target).into_iter().rev() {
            self.rest.push_front(name);
        }
        None
    }

    /// The kernel checks search permission on a folder before it looks up any name in it, `.` and
    /// `..` included, so an explicit one fails where the folder cannot be searched. Every other
    /// name is checked by its own open below the folder.
    fn search(&self, name: &[u8]) -> Option<End> {
        let label = path(&self.child(name));
        match open_below(self.current(), b".", HANDLE) {
            Ok(_) => None,
            Err(Refused::Errno(errno)) => Some(End::Missing { label, errno }),
            Err(why) => Some(End::Refused { label, why }),
        }
    }

    /// `..` leaves the current folder. At the root it leaves the root, except at `/`, whose
    /// parent is itself.
    fn climb(&mut self) -> Option<End> {
        if self.folders.pop().is_some() {
            return None;
        }
        let root = self.root;
        root.path()
            .parent()
            .map(|parent| self.escape(parent.to_owned()))
    }

    /// The remaining names joined onto `rest`. A trailing slash's empty name adds a final `/`.
    fn escape(&mut self, mut rest: PathBuf) -> End {
        rest.extend(self.rest.drain(..).map(|name| path(&name)));
        let hops = self.hops;
        End::Escaped { rest, hops }
    }

    /// The lookup stops at `label`, another mount's root, and hands back the names left below it.
    /// Mounts on regular files are refused when the caller tries to pin the mount as a directory.
    fn cross(&mut self, label: Vec<u8>) -> End {
        let mut rest = PathBuf::new();
        rest.extend(self.rest.drain(..).map(|name| path(&name)));
        let hops = self.hops;
        End::Crossed {
            label: path(&label),
            rest,
            hops,
        }
    }

    /// The end when the path ran out on a folder already walked into, or on the root.
    fn here(&self) -> End {
        match Stamp::of_on(self.current(), self.root.mount()) {
            Ok(stamp) => End::Found {
                label: path(self.label()),
                stamp,
            },
            Err(why) => End::Refused {
                label: path(self.label()),
                why,
            },
        }
    }

    fn open(&self, name: &[u8]) -> Result<OwnedFd, Refused> {
        open_below(self.current(), name, HANDLE)
    }

    /// The folder walked into last, or the root.
    fn current(&self) -> BorrowedFd<'_> {
        self.folders
            .last()
            .map_or(self.root.fd(), |folder| folder.fd.as_fd())
    }

    fn in_folder(&self) -> bool {
        self.folders.last().is_none_or(|folder| folder.is_dir)
    }

    fn label(&self) -> &[u8] {
        self.folders.last().map_or(&[], |folder| &folder.label)
    }

    fn child(&self, name: &[u8]) -> Vec<u8> {
        let mut label = self.label().to_vec();
        if !label.is_empty() {
            label.push(b'/');
        }
        label.extend_from_slice(name);
        label
    }
}

/// A trailing `/`, kept as the one name no component can be. It holds the kernel's rule that the
/// object before it is a folder, and unlike `.` asks for no search permission on it.
const SLASH: &[u8] = b"";

/// The names of a path in order, dropping empty components, with [`SLASH`] for a trailing `/`.
fn components(path: &[u8]) -> VecDeque<Vec<u8>> {
    let mut names: VecDeque<Vec<u8>> = path
        .split(|b| *b == b'/')
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    if path.ends_with(b"/") && !names.is_empty() {
        names.push_back(SLASH.to_vec());
    }
    names
}

fn path(label: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(label))
}
