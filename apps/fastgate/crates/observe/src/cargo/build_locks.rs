//! The advisory locks Cargo takes in its declared artifact directory and profile.

use super::{Identity, LINKS, ObservedCall, PATH, directory, invalid, regular_identity};
use crate::{Act, Base, Kernel, Question};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{Mode, OFlags, ResolveFlags, fstat, openat2};
use rustix::io::Errno;
use std::io;
use std::path::{Component, Path, PathBuf};

const BUILD_LOCK: &str = ".cargo-build-lock";
const PROFILE_LOCK: &str = ".cargo-lock";
const BENEATH: ResolveFlags = LINKS
    .union(ResolveFlags::BENEATH)
    .union(ResolveFlags::NO_XDEV);

#[derive(Clone, Default)]
pub(crate) struct BuildLocks(Vec<BuildLock>);

impl BuildLocks {
    pub(super) fn capture(targets: &[PathBuf], profile: Option<&str>) -> Self {
        let profile = profile.filter(|name| profile_component(name));
        let mut locks = Vec::new();
        for target in targets {
            locks.extend(BuildLock::capture(target, None, BUILD_LOCK).ok());
            if let Some(profile) = profile {
                locks.extend(
                    [BUILD_LOCK, PROFILE_LOCK]
                        .into_iter()
                        .filter_map(|name| BuildLock::capture(target, Some(profile), name).ok()),
                );
            }
        }
        Self(locks)
    }

    pub(crate) fn project(&mut self, call: &Question, path: &Path, cargo: bool) -> bool {
        let direct = path
            .parent()
            .is_some_and(|parent| self.0.iter().any(|lock| lock.knows_directory(parent)));
        let mut projected = false;
        for lock in &mut self.0 {
            projected |= lock.project(call, path, cargo, direct);
        }
        projected
    }

    /// A cold mount probe can use a name the verified lineage has already created.
    pub(crate) fn created(&self, path: &Path) -> bool {
        self.0.iter().any(|lock| {
            lock.tainted.is_none()
                && (lock.parent == path && lock.directory_created
                    || lock.name == path && lock.file_created)
        })
    }

    pub(crate) fn verify(&self) -> Result<(), String> {
        self.0.iter().try_for_each(BuildLock::verify)
    }
}

fn profile_component(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Clone)]
struct BuildLock {
    target: PathBuf,
    parent: PathBuf,
    name: PathBuf,
    before: Snapshot,
    projected: Option<ObservedCall>,
    directory_created: bool,
    file_created: bool,
    tainted: Option<(ObservedCall, PathBuf)>,
}

impl BuildLock {
    fn capture(target: &Path, profile: Option<&str>, name: &str) -> io::Result<Self> {
        let parent = profile.map_or_else(|| target.to_owned(), |name| target.join(name));
        let name = parent.join(name);
        let before = Snapshot::read(target, &name)?;
        Ok(Self {
            target: target.to_owned(),
            parent,
            name,
            before,
            projected: None,
            directory_created: false,
            file_created: false,
            tainted: None,
        })
    }

    fn knows_directory(&self, path: &Path) -> bool {
        path == self.target
            || path == self.parent && (self.before.parent.is_some() || self.directory_created)
    }

    fn project(&mut self, call: &Question, path: &Path, cargo: bool, direct: bool) -> bool {
        let exact = path == self.name;
        let permitted = exact && cargo && self.permitted(call);
        if call.outcome.is_ok() {
            self.observe_success(call, path, cargo, permitted, direct);
        }
        if permitted {
            self.projected = Some(ObservedCall::of(call));
        }
        permitted
    }

    fn permitted(&self, call: &Question) -> bool {
        if self.tainted.is_some() {
            return false;
        }
        if !call.outcome.is_ok() && call.outcome.errno() != Some("ENOENT") {
            return false;
        }
        let present = self.before.file.is_some() || self.file_created;
        let parent = self.before.parent.is_some() || self.directory_created;
        match call.act {
            Act::Open => {
                !["O_PATH", "O_DIRECTORY", "O_TMPFILE"]
                    .into_iter()
                    .any(|flag| call.flag(flag))
                    && (!call.outcome.is_ok()
                        || parent
                            && (present || call.flag("O_CREAT"))
                            && matches!(&call.kernel, Some(Kernel::Path(path)) if *path == self.name))
            }
            Act::Stat => !call.is_access() && (!call.outcome.is_ok() || present),
            Act::Change => present && (truncates(call) || self.locks_exact_descriptor(call)),
            _ => false,
        }
    }

    fn locks_exact_descriptor(&self, call: &Question) -> bool {
        call.is_advisory_lock()
            && matches!(&call.base, Base::Descriptor(path) if *path == self.name)
    }

    fn observe_success(
        &mut self,
        call: &Question,
        path: &Path,
        cargo: bool,
        permitted: bool,
        direct: bool,
    ) {
        if permitted && call.act == Act::Open && call.flag("O_CREAT") {
            self.file_created |= self.before.file.is_none();
        }
        if path == self.parent
            && call.act == Act::Change
            && matches!(call.call, "mkdir" | "mkdirat")
            && cargo
            && self.before.parent.is_none()
            && !self.directory_created
        {
            self.directory_created = true;
        } else if !permitted
            && (self.name.starts_with(path) && can_change_name(call)
                || self.aliased_mutation(call, path, direct))
        {
            self.tainted
                .get_or_insert_with(|| (ObservedCall::of(call), path.to_owned()));
        }
    }

    fn aliased_mutation(&self, call: &Question, path: &Path, direct: bool) -> bool {
        if !can_replace_entry(call) {
            return false;
        }
        // Rename and unlink report a spelling, not the inode affected. A temporary swap
        // through an alias can restore both snapshots while the open names a different inode.
        if path.components().any(|part| part == Component::ParentDir) {
            return true;
        }
        if direct && path.starts_with(&self.target) {
            return false;
        }
        let name = path.file_name();
        name == self.name.file_name()
            || can_move_directory(call)
                && name.is_some()
                && self.parent.ancestors().any(|dir| dir.file_name() == name)
    }

    fn verify(&self) -> Result<(), String> {
        let Some(projected) = &self.projected else {
            return Ok(());
        };
        let fault = |why| {
            format!(
                "build lock {}: {why}; last projected {projected}",
                self.name.display()
            )
        };
        if let Some((call, path)) = &self.tainted {
            return Err(fault(format!(
                "recorded mutation of {} may have replaced it: {call}",
                path.display()
            )));
        }
        let after = Snapshot::read(&self.target, &self.name)
            .map_err(|why| fault(format!("could not inspect it at retirement: {why}")))?;
        let mismatch = if self.before.target != after.target {
            Some("declared target identity changed")
        } else if !same_or_created(self.before.parent, after.parent, self.directory_created) {
            Some("parent directory identity or presence changed without proof")
        } else if !same_or_created(self.before.file, after.file, self.file_created) {
            Some("file identity or presence changed without proof")
        } else {
            None
        };
        mismatch.map_or(Ok(()), |why| Err(fault(why.into())))
    }
}

fn can_change_name(call: &Question) -> bool {
    call.act == Act::Change && !truncates(call)
        || call.act == Act::Open && call.flag("O_CREAT") && !call.flag("O_PATH")
}

pub(crate) fn can_replace_entry(call: &Question) -> bool {
    if call.act == Act::Open {
        return can_change_name(call);
    }
    can_move_directory(call)
        || matches!(
            call.call,
            "link"
                | "linkat"
                | "symlink"
                | "symlinkat"
                | "mkdir"
                | "mkdirat"
                | "mknod"
                | "mknodat"
                | "unlink"
                | "unlinkat"
        )
}

pub(crate) fn can_move_directory(call: &Question) -> bool {
    matches!(call.call, "rename" | "renameat" | "renameat2" | "rmdir")
        || call.call == "unlinkat" && call.flag("AT_REMOVEDIR")
}

fn truncates(call: &Question) -> bool {
    matches!(
        call.call,
        "truncate" | "truncate64" | "ftruncate" | "ftruncate64"
    )
}

fn same_or_created(before: Option<Identity>, after: Option<Identity>, created: bool) -> bool {
    before.map_or(after.is_some() == created, |before| after == Some(before))
}

#[derive(Clone, Copy)]
struct Snapshot {
    target: Identity,
    parent: Option<Identity>,
    file: Option<Identity>,
}

impl Snapshot {
    fn read(target: &Path, path: &Path) -> io::Result<Self> {
        let root = directory(target).map_err(|why| at("build target", target, why))?;
        let root_id = fstat(&root)
            .map_err(|why| at("build target", target, why.into()))?
            .into();
        let parent = path.parent().ok_or_else(invalid)?;
        let profile = parent.strip_prefix(target).map_err(|_| invalid())?;
        let parent_fd = if profile.as_os_str().is_empty() {
            Some(root)
        } else {
            entry(&root, profile, OFlags::DIRECTORY).map_err(|why| at("profile", parent, why))?
        };
        let Some(parent_fd) = parent_fd else {
            return Ok(Self {
                target: root_id,
                parent: None,
                file: None,
            });
        };
        let name = path.file_name().ok_or_else(invalid)?;
        let file = entry(&parent_fd, Path::new(name), OFlags::empty())?
            .map(regular_identity)
            .transpose()?;
        Ok(Self {
            target: root_id,
            parent: Some(
                fstat(&parent_fd)
                    .map_err(|why| at("parent", parent, why.into()))?
                    .into(),
            ),
            file,
        })
    }
}

fn at(stage: &str, path: &Path, why: io::Error) -> io::Error {
    io::Error::new(why.kind(), format!("{stage} {}: {why}", path.display()))
}

fn entry(parent: impl AsFd, name: &Path, flags: OFlags) -> io::Result<Option<OwnedFd>> {
    match openat2(parent, name, PATH | flags, Mode::empty(), BENEATH) {
        Ok(file) => Ok(Some(file)),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
