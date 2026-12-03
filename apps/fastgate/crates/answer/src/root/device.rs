//! Proves the type and availability of the constant and entropy devices without reading them.

use super::{HANDLE, Root, check_label};
use crate::{Kind, Refused, Stamp};
use rustix::fs::{Access, AtFlags, StatVfsMountFlags, StatxFlags, fstatvfs, statx};
use std::path::Path;

/// Only the canonical Linux null, zero and entropy devices have content-free read answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelDevice {
    Null,
    Zero,
    Random,
    Urandom,
}

impl KernelDevice {
    fn minor(self) -> u32 {
        match self {
            Self::Null => 3,
            Self::Zero => 5,
            Self::Random => 8,
            Self::Urandom => 9,
        }
    }

    fn permissions(self) -> Access {
        if self == Self::Null {
            Access::READ_OK | Access::WRITE_OK
        } else {
            Access::READ_OK
        }
    }
}

impl Root {
    /// Proves that a pinned name still reaches a usable kernel device of the expected kind.
    /// The node contributes metadata and its canonical identity. Its bytes are never read.
    pub fn kernel_device(
        &self,
        label: &Path,
        expected: Stamp,
    ) -> Result<Option<KernelDevice>, Refused> {
        if expected.kind() != Kind::CharDevice {
            return Ok(None);
        }
        let device = match self.path().join(label).to_str() {
            Some("/dev/null") => KernelDevice::Null,
            Some("/dev/zero") => KernelDevice::Zero,
            Some("/dev/random") => KernelDevice::Random,
            Some("/dev/urandom") => KernelDevice::Urandom,
            _ => return Ok(None),
        };
        let fd = self.open(check_label(label)?, HANDLE)?;
        if Stamp::of_on(&fd, self.mount())? != expected {
            return Err(Refused::Changed);
        }
        let stat = statx(&fd, "", AtFlags::EMPTY_PATH, StatxFlags::TYPE).map_err(Refused::Errno)?;
        if (stat.stx_rdev_major, stat.stx_rdev_minor) != (1, device.minor())
            || fstatvfs(&fd)
                .map_err(Refused::Errno)?
                .f_flag
                .contains(StatVfsMountFlags::NODEV)
        {
            return Ok(None);
        }
        self.verify_access(label, &expected, device.permissions())?;
        Ok(Some(device))
    }
}
