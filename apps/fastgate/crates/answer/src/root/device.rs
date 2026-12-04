//! Proves kernel device identities without reading them.

use super::{HANDLE, Root, StampMatch, check_label};
use crate::{Kind, Refused, Stamp};
use rustix::fs::{Access, StatVfsMountFlags, fstatvfs};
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
        let device = self.kernel_device_matching(label, &expected, Stamp::eq)?;
        if let Some(device) = device {
            self.verify_access(label, &expected, device.permissions())?;
        }
        Ok(device)
    }

    /// Rechecks a known kernel device and its permissions for a warm answer.
    pub fn warm_kernel_device(
        &self,
        label: &Path,
        expected: Stamp,
    ) -> Result<Option<KernelDevice>, Refused> {
        let device = self.kernel_device_matching(label, &expected, Stamp::same_character_device)?;
        if let Some(device) = device {
            self.agreeing_access(
                label,
                &expected,
                device.permissions(),
                Stamp::same_character_device,
            )?;
        }
        Ok(device)
    }

    fn kernel_device_matching(
        &self,
        label: &Path,
        expected: &Stamp,
        matches: StampMatch,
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
        self.device_node(label, expected, (1, device.minor()), matches)
            .map(|usable| usable.then_some(device))
    }

    /// Checks for a direct Linux controlling-terminal device on a device-enabled mount.
    pub fn controlling_terminal_device(
        &self,
        label: &Path,
        expected: &Stamp,
    ) -> Result<bool, Refused> {
        self.terminal_device_matching(label, expected, Stamp::eq)
    }

    /// Rechecks the identity of a direct Linux controlling-terminal device for a warm answer.
    pub fn warm_controlling_terminal_device(
        &self,
        label: &Path,
        expected: &Stamp,
    ) -> Result<bool, Refused> {
        self.terminal_device_matching(label, expected, Stamp::same_character_device)
    }

    fn terminal_device_matching(
        &self,
        label: &Path,
        expected: &Stamp,
        matches: StampMatch,
    ) -> Result<bool, Refused> {
        if expected.kind() != Kind::CharDevice || expected.links() != 1 {
            return Ok(false);
        }
        self.device_node(label, expected, (5, 0), matches)
    }

    pub(super) fn device_node(
        &self,
        label: &Path,
        expected: &Stamp,
        device: (u32, u32),
        matches: StampMatch,
    ) -> Result<bool, Refused> {
        let fd = self.open(check_label(label)?, HANDLE)?;
        let live = Stamp::of_on(&fd, self.mount())?;
        if !matches(expected, &live) {
            return Err(Refused::Changed);
        }
        Ok(live.rdev() == Some(device)
            && !fstatvfs(&fd)
                .map_err(Refused::Errno)?
                .f_flag
                .contains(StatVfsMountFlags::NODEV))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_tree::{AccessMode, Ask};

    fn aged(stamp: Stamp) -> Stamp {
        let mut bytes = stamp.to_bytes();
        bytes[48] ^= 1;
        Stamp::from_bytes(&bytes).unwrap()
    }

    #[test]
    fn warm_null_keeps_access_answers_when_its_time_differs() {
        let root = Root::pin(Path::new("/dev")).unwrap();
        let name = Path::new("null");
        let stamp = root.stat(name).unwrap();
        let aged = aged(stamp);
        let ask = Ask::access(AccessMode::READ) | Ask::access(AccessMode::EXECUTE);

        assert_eq!(
            root.warm_kernel_device(name, aged),
            Ok(Some(KernelDevice::Null))
        );
        assert_eq!(root.kernel_device(name, aged), Err(Refused::Changed));
        let access = root
            .character_device_access_queries(name, &aged, ask)
            .unwrap();
        assert_eq!(access.result(AccessMode::READ), Some(None));
        assert_eq!(
            root.character_device_access_queries(name, &stamp, ask),
            Ok(access)
        );
        assert_eq!(root.access_queries(name, &aged, ask), Err(Refused::Changed));
    }

    #[test]
    fn warm_terminal_checks_the_number_and_keeps_cold_timestamp_evidence() {
        let root = Root::pin(Path::new("/dev")).unwrap();
        let name = Path::new("tty");
        let stamp = aged(root.stat(name).unwrap());
        assert_eq!(
            root.warm_controlling_terminal_device(name, &stamp),
            Ok(true)
        );
        assert_eq!(
            root.controlling_terminal_device(name, &stamp),
            Err(Refused::Changed)
        );

        let mut bytes = stamp.to_bytes();
        bytes[76] ^= 1;
        let other = Stamp::from_bytes(&bytes).unwrap();
        assert_eq!(
            root.warm_controlling_terminal_device(name, &other),
            Err(Refused::Changed)
        );
    }
}
