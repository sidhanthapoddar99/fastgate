use rustix::{
    fd::AsFd,
    fs::{StatVfsMountFlags as Flags, fstatvfs},
};
use serde::{Deserialize, Serialize};
use std::io;

const RESTRICTIONS: Flags = Flags::RDONLY
    .union(Flags::NOSUID)
    .union(Flags::NODEV)
    .union(Flags::NOEXEC);

/// Execution-relevant flags on the pinned checkout, scoped to the actual mount.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MountPolicy(u64);

impl MountPolicy {
    pub fn read(fd: impl AsFd) -> io::Result<Self> {
        Ok(Self((fstatvfs(fd)?.f_flag & RESTRICTIONS).bits()))
    }

    pub fn key_flags(self) -> [u8; 8] {
        self.0.to_le_bytes()
    }

    /// The ordinary runner cannot execute a binary from a noexec checkout.
    pub fn can_execute(self) -> bool {
        self.0 & Flags::NOEXEC.bits() == 0
    }

    pub(super) fn verify_live_projection(
        self,
        checkout: impl AsFd,
        entered: impl AsFd,
    ) -> io::Result<()> {
        let ordinary = Self::read(checkout)?;
        if ordinary != self {
            return Err(io::Error::other(
                "the pinned checkout mount policy changed before exec",
            ));
        }
        ordinary.verify_projection(entered)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_noexec_checkout_cannot_supply_a_protected_executable() {
        let mount = std::fs::File::open("/proc").unwrap();
        let flags = MountPolicy::read(&mount).unwrap();
        assert_eq!(
            flags.can_execute(),
            !fstatvfs(mount).unwrap().f_flag.contains(Flags::NOEXEC)
        );
        assert!(!MountPolicy(Flags::NOEXEC.bits()).can_execute());
    }
}
