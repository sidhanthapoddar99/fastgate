use super::{Allocation, OutputCap, RootIdentity};
use crate::model::{Registration, Who};
use crate::store::activation::identity;
use crate::store::io;
use fast_gate_diag::Result;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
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
    require_outside_checkout(&parent, &who.worktree)?;
    let nonce_path = Path::new("/proc/sys/kernel/random/uuid");
    let nonce =
        std::fs::read_to_string(nonce_path).map_err(|error| io(nonce_path, "read", &error))?;
    let nonce = crate::RunId::new(nonce.trim())?;
    let parent_id =
        RootIdentity::durable(&handle).map_err(|error| io(&parent, "identified", &error.into()))?;
    Ok(Allocation {
        producer: registration.clone(),
        project: who.project.clone(),
        checkout: who.worktree.clone(),
        filesystem: identity::backing(&parent)?,
        parent,
        nonce,
        parent_id,
    })
}

pub(super) fn open(path: &Path) -> Result<OwnedFd> {
    fs::openat2(fs::CWD, path, OPEN, Mode::empty(), NO_LINKS)
        .map_err(|error| io(path, "opened for shared output", &error.into()))
}

fn require_outside_checkout(parent: &Path, checkout: &Path) -> Result<()> {
    let expected = crate::store::identity(checkout)?;
    for path in parent.ancestors() {
        if crate::store::identity(path)? == expected {
            return Err(io(
                parent,
                "funded",
                &std::io::Error::other("shared output backing must be outside the checkout"),
            ));
        }
    }
    Ok(())
}

pub(super) enum Created {
    Bound(PathBuf, RootIdentity),
    Foreign,
}

pub(super) fn create(allocation: &Allocation) -> Result<Created> {
    let run = &allocation.producer.run;
    let parent = pinned_parent(run, allocation, true)?;
    let path = allocation.path();
    let name = path.file_name().expect("generation directory name");
    match fs::mkdirat(&parent, name, Mode::RWXU) {
        Ok(()) => {}
        Err(Errno::EXIST) => return Ok(Created::Foreign),
        Err(error) => return Err(io(&path, "created", &error.into())),
    }
    let (_, identity) = pinned_child(&parent, &path)?
        .ok_or_else(|| super::refused(run, "its created output directory disappeared"))?;
    sync_parent(&parent, &allocation.parent)?;
    Ok(Created::Bound(path, identity))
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
    let parent = pinned_parent(run, allocation, same_boot)?;
    let (_, found) = pinned_child(&parent, &allocation.path())?
        .ok_or_else(|| super::refused(run, "its exact output backing could not be found"))?;
    check_root(run, expected, found, same_boot)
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
        let parent = allocation.path().join(super::provider::NAME);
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

/// Bind the retiring name before authorizing unlink. Absence at the original name alone
/// does not prove that the backing was removed.
pub(super) fn quarantine(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
    expected: RootIdentity,
) -> Result<()> {
    let Some((parent, same_boot)) = removal_parent(run, boot, allocation)? else {
        return Ok(());
    };
    let original = allocation.path();
    let clearing = allocation.clearing();
    if let Some((_, actual)) = pinned_child(&parent, &original)? {
        check_root(run, expected, actual, same_boot)?;
        let name = original.file_name().expect("generation name");
        let next = clearing.file_name().expect("retiring name");
        match fs::renameat_with(&parent, name, &parent, next, fs::RenameFlags::NOREPLACE) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(io(&original, "set aside", &error.into())),
        }
    }
    let (_, identity) = pinned_child(&parent, &clearing)?
        .ok_or_else(|| super::refused(run, "its exact output backing could not be found"))?;
    check_root(run, expected, identity, same_boot)?;
    sync_parent(&parent, &allocation.parent)
}

pub(super) fn remove(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
    binding: super::Removal,
) -> Result<()> {
    remove_with(run, boot, allocation, binding, sync_parent)
}

fn remove_with(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
    binding: super::Removal,
    sync: impl FnOnce(&OwnedFd, &Path) -> Result<()>,
) -> Result<()> {
    let Some((parent, same_boot)) = removal_parent(run, boot, allocation)? else {
        return Ok(());
    };
    if pinned_child(&parent, &allocation.path())?.is_some() {
        return Err(super::refused(
            run,
            "an unverified entry still uses the output name",
        ));
    }
    let path = allocation.clearing();
    match (binding, pinned_child(&parent, &path)?) {
        (super::Removal::Clearing(expected), Some((root, actual))) => {
            check_root(run, expected, actual, same_boot)?;
            crate::builds::clear_owned_output(&root).map_err(|e| io(&path, "cleared", &e))?;
            let current = pinned_child(&parent, &path)?
                .ok_or_else(|| super::refused(run, "its retiring output moved during removal"))?;
            check_root(run, expected, current.1, same_boot)?;
            let name = path.file_name().expect("retiring output name");
            fs::unlinkat(&parent, name, fs::AtFlags::REMOVEDIR)
                .map_err(|error| io(&path, "removed", &error.into()))?;
        }
        (super::Removal::Clearing(_) | super::Removal::Unbound, None) => {}
        _ => {
            return Err(super::refused(
                run,
                "its output removal has no matching proof",
            ));
        }
    }
    // Replay also flushes the parent if an earlier cleaner stopped after unlink.
    sync(&parent, &allocation.parent)
}

fn removal_parent(
    run: &crate::RunId,
    boot: &str,
    allocation: &Allocation,
) -> Result<Option<(OwnedFd, bool)>> {
    let same_boot = boot == crate::store::boot_id()?;
    if !same_boot && matches!(allocation.filesystem, identity::Filesystem::Tmpfs { .. }) {
        return Ok(None);
    }
    pinned_parent(run, allocation, same_boot).map(|parent| Some((parent, same_boot)))
}

fn pinned_parent(run: &crate::RunId, allocation: &Allocation, same_boot: bool) -> Result<OwnedFd> {
    let parent = open(&allocation.parent)?;
    let found = RootIdentity::durable(&parent)
        .map_err(|error| io(&allocation.parent, "identified", &error.into()))?;
    if !same_root(allocation.parent_id, found, same_boot)
        || (!same_boot && identity::backing(&allocation.parent)? != allocation.filesystem)
    {
        return Err(super::refused(
            run,
            "its output parent no longer matches the claim",
        ));
    }
    Ok(parent)
}

fn pinned_child(parent: &OwnedFd, path: &Path) -> Result<Option<(OwnedFd, RootIdentity)>> {
    let name = path.file_name().expect("output name");
    let fd = match fs::openat2(
        parent,
        name,
        OPEN,
        Mode::empty(),
        NO_LINKS | ResolveFlags::NO_XDEV | ResolveFlags::BENEATH,
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(io(path, "opened", &error.into())),
    };
    let identity =
        RootIdentity::durable(&fd).map_err(|error| io(path, "identified", &error.into()))?;
    Ok(Some((fd, identity)))
}

fn check_root(
    run: &crate::RunId,
    expected: RootIdentity,
    found: RootIdentity,
    same_boot: bool,
) -> Result<()> {
    if !same_root(expected, found, same_boot) {
        return Err(super::refused(run, "its output directory changed identity"));
    }
    Ok(())
}

fn sync_parent(parent: &OwnedFd, path: &Path) -> Result<()> {
    fs::fsync(parent).map_err(|error| io(path, "synced", &error.into()))
}

fn same_root(expected: RootIdentity, found: RootIdentity, same_boot: bool) -> bool {
    if same_boot {
        expected == found
    } else {
        expected.inode == found.inode && expected.birth.is_some() && expected.birth == found.birth
    }
}

#[cfg(test)]
mod tests;
