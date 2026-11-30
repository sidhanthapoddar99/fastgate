//! Kernel restrictions for the trusted producer launcher after it enters its execution view.

mod ipc;
pub mod launch;
mod shm;

pub use shm::SharedMemoryBaseline;

use landlock::{
    ABI, Access, AccessFs, AccessNet, BitFlags, CompatLevel, Compatible, PathBeneath,
    RestrictSelfAttr, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus, Scope,
};
use rustix::fs::{FileType, fstat, makedev};
use std::{io, os::fd::BorrowedFd};

const ABI: ABI = ABI::V9;

pub fn replace_stdin(device: BorrowedFd<'_>) -> io::Result<()> {
    Ok(nix::unistd::dup2_stdin(device)?)
}

/// The launcher opens and verifies rules inside the exact protected view before granting access.
pub struct Grant<'a> {
    pub fd: BorrowedFd<'a>,
    pub access: AccessMode,
}

#[derive(Clone, Copy)]
pub enum AccessMode {
    ReadOnly,
    Scratch,
    Null,
    Zero,
}

/// Call in the producer after preparing its private mounts and descriptor table. An error may
/// leave some restrictions installed. In that case the producer must exit before the payload.
pub fn enforce(grants: &[Grant<'_>]) -> io::Result<()> {
    let ipc = ipc::filter()?;
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::SoftRequirement)
        .handle_access(AccessFs::from_all(ABI))
        .and_then(|rules| rules.handle_access(AccessNet::from_all(ABI)))
        .and_then(|rules| rules.scope(Scope::from_all(ABI)))
        .and_then(Ruleset::create)
        .map_err(io::Error::other)?;
    for grant in grants {
        let rights = grant.rights()?;
        rules = rules
            .add_rule(PathBeneath::new(grant.fd, rights))
            .map_err(io::Error::other)?;
    }
    let status = rules
        .all_threads(true)
        .and_then(|rules| rules.restrict_self())
        .map_err(io::Error::other)?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs || !status.all_threads
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the kernel could not enforce the full Landlock policy",
        ));
    }
    seccompiler::apply_filter_all_threads(&ipc).map_err(io::Error::other)
}

impl Grant<'_> {
    fn rights(&self) -> io::Result<BitFlags<AccessFs>> {
        let meta = fstat(self.fd)?;
        let kind = FileType::from_raw_mode(meta.st_mode);
        let read = AccessFs::ReadFile | AccessFs::Execute;
        match self.access {
            AccessMode::ReadOnly if kind == FileType::RegularFile => Ok(read),
            AccessMode::ReadOnly if kind == FileType::Directory => Ok(read | AccessFs::ReadDir),
            AccessMode::Scratch if kind == FileType::Directory => {
                let mut rights = AccessFs::from_all(ABI);
                rights.remove(
                    AccessFs::Execute
                        | AccessFs::MakeBlock
                        | AccessFs::MakeChar
                        | AccessFs::IoctlDev
                        | AccessFs::ResolveUnix,
                );
                Ok(rights)
            }
            AccessMode::Null
                if kind == FileType::CharacterDevice && meta.st_rdev == makedev(1, 3) =>
            {
                Ok(AccessFs::ReadFile | AccessFs::WriteFile)
            }
            AccessMode::Zero
                if kind == FileType::CharacterDevice && meta.st_rdev == makedev(1, 5) =>
            {
                Ok(AccessFs::ReadFile.into())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the sandbox grant has the wrong object type",
            )),
        }
    }
}

#[cfg(test)]
mod tests;
