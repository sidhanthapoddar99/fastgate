use super::{Allocation, GenerationId, OutputCap, RootIdentity};
use crate::model::{Registration, Who};
use crate::store::activation::identity;
use crate::store::{Store, io};
use fast_gate_diag::Result;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::path::{Path, PathBuf};

const OPEN: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);

pub(super) fn prepare(
    cap: &OutputCap,
    registration: &Registration,
    who: &Who,
) -> Result<Allocation> {
    let parent = match cap {
        OutputCap::Ram { .. } => crate::launch::output_ram_root()
            .map_err(|error| io(Path::new("/tmp"), "opened for shared output", &error))?,
        OutputCap::Disk { backing, .. } => {
            open(backing)?;
            let path = backing.join(".fastgate-outputs");
            crate::store::make_dir(&path)?;
            path
        }
    };
    let handle = open(&parent)?;
    crate::store::check_dir(&parent)?;
    let stat = fs::fstat(&handle).map_err(|error| io(&parent, "read", &error.into()))?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Err(super::refused(
            &registration.run,
            "its output parent is not private",
        ));
    }
    let parent_id =
        RootIdentity::durable(&handle).map_err(|error| io(&parent, "identified", &error.into()))?;
    Ok(Allocation {
        producer: registration.clone(),
        project: who.project.clone(),
        checkout: who.worktree.clone(),
        filesystem: identity::backing(&parent)?,
        parent,
        parent_id,
    })
}

pub(super) fn open(path: &Path) -> Result<OwnedFd> {
    fs::openat2(fs::CWD, path, OPEN, Mode::empty(), NO_LINKS)
        .map_err(|error| io(path, "opened for shared output", &error.into()))
}

pub(super) fn create(
    store: &Store,
    id: &GenerationId,
    allocation: &Allocation,
) -> Result<(PathBuf, RootIdentity)> {
    let parent = open(&allocation.parent)?;
    let identity = RootIdentity::durable(&parent)
        .map_err(|error| io(&allocation.parent, "identified", &error.into()))?;
    if identity != allocation.parent_id {
        return Err(super::refused(
            id.producer(),
            "its output parent changed identity",
        ));
    }
    let path = allocation.path(id.producer());
    let name = path.file_name().expect("generation directory name");
    fs::mkdirat(&parent, name, Mode::RWXU).map_err(|e| io(&path, "created", &e.into()))?;
    fs::fsync(&parent).map_err(|e| io(&path, "synced", &e.into()))?;
    let root = fs::openat2(
        &parent,
        name,
        OPEN,
        Mode::empty(),
        NO_LINKS | ResolveFlags::NO_XDEV | ResolveFlags::BENEATH,
    )
    .map_err(|error| io(&path, "pinned", &error.into()))?;
    let identity =
        RootIdentity::durable(&root).map_err(|error| io(&path, "identified", &error.into()))?;
    store.check_pinned()?;
    Ok((path, identity))
}

pub(super) fn verify_bound(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
    expected: RootIdentity,
) -> Result<()> {
    let same_boot = boot == crate::store::boot_id()?;
    if !same_boot && matches!(allocation.filesystem, identity::Filesystem::Tmpfs { .. }) {
        return Ok(());
    }
    let path = allocation.path(run);
    let root = open(&path)?;
    let found =
        RootIdentity::durable(&root).map_err(|e| io(&path, "identified for removal", &e.into()))?;
    if !same_root(expected, found, same_boot) {
        return Err(super::refused(run, "its output directory changed identity"));
    }
    Ok(())
}

pub(super) fn recover_provider(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
    root: RootIdentity,
    control: RootIdentity,
) -> Result<()> {
    // Mounts from a previous boot are gone. The backing still needs normal removal proof.
    if boot == crate::store::boot_id()? {
        verify_bound(run, boot, allocation, root)?;
        let parent = allocation.path(run).join(super::provider::NAME);
        let path = parent.join("control");
        crate::lanes::LaneJournal::recover_shared_output(
            &path,
            &parent.join(super::provider::PAYLOAD),
            control,
            &allocation.producer,
        )
        .map_err(|error| io(&path, "recovered", &error))?;
    }
    Ok(())
}

pub(super) fn remove(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
    binding: super::Removal,
) -> Result<()> {
    let same_boot = boot == crate::store::boot_id()?;
    if !same_boot && matches!(allocation.filesystem, identity::Filesystem::Tmpfs { .. }) {
        return Ok(());
    }
    let parent = open(&allocation.parent)?;
    let found = RootIdentity::durable(&parent)
        .map_err(|e| io(&allocation.parent, "identified for removal", &e.into()))?;
    if !same_root(allocation.parent_id, found, same_boot)
        || (!same_boot && identity::backing(&allocation.parent)? != allocation.filesystem)
    {
        return Err(super::refused(
            run,
            "its output parent no longer matches the removal claim",
        ));
    }
    let path = allocation.path(run);
    let name = path.file_name().expect("generation name");
    let root = match fs::openat2(
        &parent,
        name,
        OPEN,
        Mode::empty(),
        NO_LINKS | ResolveFlags::NO_XDEV | ResolveFlags::BENEATH,
    ) {
        Ok(root) => root,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(e) => return Err(io(&path, "opened for removal", &e.into())),
    };
    if let super::Removal::Bound(expected) = binding {
        let found = RootIdentity::durable(&root)
            .map_err(|e| io(&path, "identified for removal", &e.into()))?;
        if !same_root(expected, found, same_boot) {
            return Err(super::refused(run, "its output directory changed identity"));
        }
        crate::builds::clear_owned_output(&root).map_err(|e| io(&path, "cleared", &e))?;
    }
    // A reservation cut before identity binding can only leave an empty, unlaunched root.
    fs::unlinkat(&parent, name, fs::AtFlags::REMOVEDIR)
        .map_err(|e| io(&path, "removed", &e.into()))?;
    fs::fsync(&parent).map_err(|e| io(&path, "synced", &e.into()))
}

fn same_root(expected: RootIdentity, found: RootIdentity, same_boot: bool) -> bool {
    if same_boot {
        expected == found
    } else {
        expected.inode == found.inode && expected.birth.is_some() && expected.birth == found.birth
    }
}
