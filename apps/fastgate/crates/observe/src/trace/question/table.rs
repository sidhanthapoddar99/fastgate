//! Which calls the narrow log reads as path calls: where each keeps its paths, and how the kernel
//! treats a link in each path's last component.

use super::{Act, Follow};

/// Where one path of a call is, and how the kernel treats a link in its last component.
#[derive(Clone, Copy)]
pub(super) struct Asks {
    pub(super) act: Act,
    /// The directory descriptor argument.
    pub(super) dir: Option<usize>,
    /// The path argument, or `None` when the call names its descriptor only.
    pub(super) path: Option<usize>,
    pub(super) flags: Option<usize>,
    link: Link,
}

#[derive(Clone, Copy)]
enum Link {
    Follow,
    NoFollow,
    /// Follows unless the flags hold `AT_SYMLINK_NOFOLLOW`.
    UnlessNoFollow,
    /// Follows only when the flags hold `AT_SYMLINK_FOLLOW`.
    IfFollow,
    /// Follows unless the effective open flags request no following or an exclusive create.
    Open,
}

const fn path(act: Act, index: usize, link: Link) -> Asks {
    Asks {
        act,
        dir: None,
        path: Some(index),
        flags: None,
        link,
    }
}

/// An `*at` path, whose directory descriptor is the argument before it.
const fn at(act: Act, index: usize, flags: Option<usize>, link: Link) -> Asks {
    Asks {
        act,
        dir: Some(index - 1),
        path: Some(index),
        flags,
        link,
    }
}

/// A call on its first argument, a descriptor.
const fn descriptor(act: Act) -> Asks {
    Asks {
        act,
        dir: Some(0),
        path: None,
        flags: None,
        link: Link::Follow,
    }
}

const OPEN: Asks = Asks {
    act: Act::Open,
    dir: None,
    path: Some(0),
    flags: Some(1),
    link: Link::Open,
};
const OPEN_AT: Asks = at(Act::Open, 1, Some(2), Link::Open);
const STAT: Asks = path(Act::Stat, 0, Link::Follow);
const LSTAT: Asks = path(Act::Stat, 0, Link::NoFollow);
const STAT_AT: Asks = at(Act::Stat, 1, Some(3), Link::UnlessNoFollow);
const ATTRIBUTES: Asks = path(Act::Attributes, 0, Link::Follow);
const LINK_ATTRIBUTES: Asks = path(Act::Attributes, 0, Link::NoFollow);
const FILE_SYSTEM: Asks = path(Act::FileSystem, 0, Link::Follow);
const LIST: Asks = descriptor(Act::List);
pub(super) const ON_DESCRIPTOR: Asks = descriptor(Act::Change);
const CHANGE: Asks = path(Act::Change, 0, Link::Follow);
const CHANGE_NAME: Asks = path(Act::Change, 0, Link::NoFollow);
const CHANGE_AT: Asks = at(Act::Change, 1, None, Link::NoFollow);
const CHANGE_TARGET_AT: Asks = at(Act::Change, 1, None, Link::Follow);
const TWO_NAMES: &[Asks] = &[CHANGE_NAME, path(Act::Change, 1, Link::NoFollow)];

/// Every call the narrow log reads as a path call, with the paths it names.
pub(super) const PATH_CALLS: &[(&str, &[Asks])] = &[
    ("open", &[OPEN]),
    ("openat", &[OPEN_AT]),
    ("openat2", &[OPEN_AT]),
    ("creat", &[path(Act::Open, 0, Link::Open)]),
    ("stat", &[STAT]),
    ("stat64", &[STAT]),
    ("access", &[STAT]),
    ("lstat", &[LSTAT]),
    ("lstat64", &[LSTAT]),
    ("newfstatat", &[STAT_AT]),
    ("fstatat64", &[STAT_AT]),
    ("statx", &[at(Act::Stat, 1, Some(2), Link::UnlessNoFollow)]),
    ("faccessat", &[at(Act::Stat, 1, None, Link::Follow)]),
    ("faccessat2", &[STAT_AT]),
    ("readlink", &[path(Act::ReadLink, 0, Link::NoFollow)]),
    ("readlinkat", &[at(Act::ReadLink, 1, None, Link::NoFollow)]),
    ("statfs", &[FILE_SYSTEM]),
    ("statfs64", &[FILE_SYSTEM]),
    ("fstatfs", &[descriptor(Act::FileSystem)]),
    ("fstatfs64", &[descriptor(Act::FileSystem)]),
    ("fgetxattr", &[descriptor(Act::Attributes)]),
    ("flistxattr", &[descriptor(Act::Attributes)]),
    ("flock", &[ON_DESCRIPTOR]),
    ("getxattr", &[ATTRIBUTES]),
    ("listxattr", &[ATTRIBUTES]),
    ("lgetxattr", &[LINK_ATTRIBUTES]),
    ("llistxattr", &[LINK_ATTRIBUTES]),
    ("execve", &[path(Act::Exec, 0, Link::Follow)]),
    (
        "execveat",
        &[at(Act::Exec, 1, Some(4), Link::UnlessNoFollow)],
    ),
    ("chdir", &[path(Act::Chdir, 0, Link::Follow)]),
    ("fchdir", &[descriptor(Act::Chdir)]),
    ("getdents", &[LIST]),
    ("getdents64", &[LIST]),
    ("fchmod", &[ON_DESCRIPTOR]),
    ("fchown", &[ON_DESCRIPTOR]),
    ("fchown32", &[ON_DESCRIPTOR]),
    ("fsetxattr", &[ON_DESCRIPTOR]),
    ("fremovexattr", &[ON_DESCRIPTOR]),
    ("ftruncate", &[ON_DESCRIPTOR]),
    ("fallocate", &[ON_DESCRIPTOR]),
    ("mkdir", &[CHANGE_NAME]),
    ("mknod", &[CHANGE_NAME]),
    ("rmdir", &[CHANGE_NAME]),
    ("unlink", &[CHANGE_NAME]),
    ("mkdirat", &[CHANGE_AT]),
    ("mknodat", &[CHANGE_AT]),
    ("unlinkat", &[at(Act::Change, 1, Some(2), Link::NoFollow)]),
    ("rename", TWO_NAMES),
    ("link", TWO_NAMES),
    (
        "renameat",
        &[CHANGE_AT, at(Act::Change, 3, None, Link::NoFollow)],
    ),
    (
        "renameat2",
        &[
            at(Act::Change, 1, Some(4), Link::NoFollow),
            at(Act::Change, 3, Some(4), Link::NoFollow),
        ],
    ),
    (
        "linkat",
        &[
            at(Act::Change, 1, Some(4), Link::IfFollow),
            at(Act::Change, 3, Some(4), Link::NoFollow),
        ],
    ),
    ("symlink", &[path(Act::Change, 1, Link::NoFollow)]),
    ("symlinkat", &[at(Act::Change, 2, None, Link::NoFollow)]),
    ("truncate", &[CHANGE]),
    ("chmod", &[CHANGE]),
    ("chown", &[CHANGE]),
    ("chown32", &[CHANGE]),
    ("utime", &[CHANGE]),
    ("utimes", &[CHANGE]),
    ("setxattr", &[CHANGE]),
    ("removexattr", &[CHANGE]),
    ("lchown", &[CHANGE_NAME]),
    ("lchown32", &[CHANGE_NAME]),
    ("lsetxattr", &[CHANGE_NAME]),
    ("lremovexattr", &[CHANGE_NAME]),
    ("fchmodat", &[CHANGE_TARGET_AT]),
    ("futimesat", &[CHANGE_TARGET_AT]),
    (
        "fchmodat2",
        &[at(Act::Change, 1, Some(3), Link::UnlessNoFollow)],
    ),
    (
        "fchownat",
        &[at(Act::Change, 1, Some(4), Link::UnlessNoFollow)],
    ),
    (
        "utimensat",
        &[at(Act::Change, 1, Some(3), Link::UnlessNoFollow)],
    ),
];

/// `ioctl` requests that read or set only a descriptor's own state, such as its blocking mode or
/// a terminal's settings.
pub(super) const DESCRIPTOR_IOCTLS: &[&str] = &[
    "TCGETS",
    "TCGETS2",
    "TIOCGWINSZ",
    "TIOCGPGRP",
    "FIONREAD",
    "FIONBIO",
    "FIOCLEX",
    "FIONCLEX",
];

/// `ioctl` requests that clone another file's extents into the descriptor's file, a write.
pub(super) const CLONE_IOCTLS: &[&str] = &[
    "FICLONE",
    "FICLONERANGE",
    "BTRFS_IOC_CLONE",
    "BTRFS_IOC_CLONE_RANGE",
    "BTRFS_IOC_CLONE or FICLONE",
    "BTRFS_IOC_CLONE_RANGE or FICLONERANGE",
];

pub(super) const CREAT_FLAGS: &str = "O_WRONLY|O_CREAT|O_TRUNC";

impl Asks {
    /// Whether the kernel follows a link in this path's last component, given the call's flags.
    pub(super) fn follow(self, flags: &str) -> Follow {
        let has = |name: &str| flags.split('|').any(|flag| flag == name);
        let follows = match self.link {
            Link::Follow => true,
            Link::NoFollow => false,
            Link::UnlessNoFollow => !has("AT_SYMLINK_NOFOLLOW"),
            Link::IfFollow => has("AT_SYMLINK_FOLLOW"),
            Link::Open => {
                !has("O_NOFOLLOW") && (has("O_PATH") || !(has("O_CREAT") && has("O_EXCL")))
            }
        };
        if follows {
            Follow::Follow
        } else {
            Follow::NoFollow
        }
    }
}
