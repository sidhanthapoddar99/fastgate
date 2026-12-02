use rustix::{
    fd::{AsFd, BorrowedFd, OwnedFd},
    fs::{self, AtFlags, Mode, OFlags, ResolveFlags, StatVfsMountFlags as Flags, StatxFlags},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

const RESTRICTIONS: Flags = Flags::RDONLY
    .union(Flags::NOSUID)
    .union(Flags::NODEV)
    .union(Flags::NOEXEC);

/// Execution-relevant flags on the pinned checkout, scoped to the actual mount.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MountPolicy(u64);

impl MountPolicy {
    pub fn read(fd: impl AsFd) -> io::Result<Self> {
        Ok(Self((fs::fstatvfs(fd)?.f_flag & RESTRICTIONS).bits()))
    }

    pub fn key_flags(self) -> [u8; 8] {
        self.0.to_le_bytes()
    }

    /// The ordinary runner cannot execute a binary from a noexec checkout.
    pub fn can_execute(self) -> bool {
        self.0 & Flags::NOEXEC.bits() == 0
    }

    pub fn verify_projection(self, fd: impl AsFd) -> io::Result<()> {
        let entered = Self::read(fd)?;
        if !self.can_execute() || !entered.can_execute() || entered.0 & self.0 != self.0 {
            return Err(io::Error::other(
                "the source mount's execution policy cannot be preserved",
            ));
        }
        Ok(())
    }
}

/// The ordinary filesystem root and exact executable pinned during source capture.
pub struct OrdinaryExecutable {
    root: OwnedFd,
    file: OwnedFd,
    pub(super) mount: ExecutableMount,
}

impl OrdinaryExecutable {
    pub fn pin(path: &Path) -> io::Result<Self> {
        let relative = path.strip_prefix("/").map_err(io::Error::other)?;
        let root = fs::open(
            "/",
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = open(&root, relative)?;
        let mount = ExecutableMount::read(&file)?;
        if !mount.policy.can_execute() {
            return Err(Errno::ACCESS.into());
        }
        Ok(Self { root, file, mount })
    }

    pub fn policy(&self) -> MountPolicy {
        self.mount.policy
    }

    pub(super) fn namespace(&self) -> BorrowedFd<'_> {
        self.root.as_fd()
    }

    /// Reopen the executable by its ordinary name, following current mounts.
    pub fn recheck(&self, path: &Path) -> io::Result<()> {
        self.mount.live(&self.root, path).map(|_| ())
    }
}

impl AsFd for OrdinaryExecutable {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ExecutableMount {
    device: u64,
    inode: u64,
    mount_id: u64,
    policy: MountPolicy,
}

impl ExecutableMount {
    fn read(file: impl AsFd) -> io::Result<Self> {
        const UNIQUE: StatxFlags = StatxFlags::from_bits_retain(nix::libc::STATX_MNT_ID_UNIQUE);
        let stat = fs::fstat(&file)?;
        let mount = fs::statx(
            &file,
            c"",
            AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC,
            UNIQUE,
        )?;
        if fs::FileType::from_raw_mode(stat.st_mode) != fs::FileType::RegularFile
            || !StatxFlags::from_bits_retain(mount.stx_mask).contains(UNIQUE)
        {
            return Err(Errno::OPNOTSUPP.into());
        }
        Ok(Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            mount_id: mount.stx_mnt_id,
            policy: MountPolicy::read(file)?,
        })
    }

    fn live(self, ordinary_root: impl AsFd, program: &Path) -> io::Result<MountPolicy> {
        let relative = program.strip_prefix("/").map_err(io::Error::other)?;
        let file = open(ordinary_root, relative)?;
        let observed = Self::read(&file)?;
        if observed != self {
            return Err(io::Error::other(
                "the mount serving the ordinary executable changed before exec",
            ));
        }
        Ok(observed.policy)
    }

    pub(super) fn verify_projection(
        self,
        ordinary_root: impl AsFd,
        program: &Path,
        entered_root: impl AsFd,
        relative: &Path,
    ) -> io::Result<()> {
        let entered = open(entered_root, relative)?;
        self.live(ordinary_root, program)?
            .verify_projection(entered)
    }
}

fn open(root: impl AsFd, path: &Path) -> io::Result<OwnedFd> {
    Ok(fs::openat2(
        root,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_noexec_checkout_cannot_supply_a_protected_executable() {
        let mount = std::fs::File::open("/proc").unwrap();
        let flags = MountPolicy::read(&mount).unwrap();
        assert_eq!(
            flags.can_execute(),
            !fs::fstatvfs(mount).unwrap().f_flag.contains(Flags::NOEXEC)
        );
        assert!(!MountPolicy(Flags::NOEXEC.bits()).can_execute());
    }
}
