//! The character device numbers that opens of the kernel's device directory received, as strace
//! named each descriptor when its open returned. A reader can compare the identity an open
//! received with the identity the same name has later.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// The directory the kernel publishes its device nodes in. Only its direct entries are kept.
const DEVICES: &str = "/dev";

/// For each entry name, the character device number that every recorded open of it received.
/// `None` when an open received anything else, or two opens received different numbers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedDevices(BTreeMap<String, Option<(u32, u32)>>);

impl OpenedDevices {
    /// Records that an open whose kernel name is `path` received `number`, or no character
    /// device. Names outside the device directory are not kept.
    pub fn note(&mut self, path: &Path, number: Option<(u32, u32)>) {
        if let Some(name) = entry(path) {
            self.add(name, number);
        }
    }

    /// Adds the opens of another log. A name whose opens disagree keeps no number.
    pub fn merge(&mut self, other: &Self) {
        for (name, number) in &other.0 {
            self.add(name, *number);
        }
    }

    /// The character device number every recorded open of `path` received.
    pub fn number(&self, path: &Path) -> Option<(u32, u32)> {
        self.0.get(entry(path)?).copied().flatten()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn retained_bytes(&self) -> Option<usize> {
        self.0.keys().try_fold(
            self.0
                .len()
                .checked_mul(size_of::<(String, Option<(u32, u32)>)>())?,
            |total, name| total.checked_add(name.capacity()),
        )
    }

    fn add(&mut self, name: &str, number: Option<(u32, u32)>) {
        self.0
            .entry(name.to_owned())
            .and_modify(|kept| {
                if *kept != number {
                    *kept = None;
                }
            })
            .or_insert(number);
    }
}

fn entry(path: &Path) -> Option<&str> {
    if path.parent()? != Path::new(DEVICES) {
        return None;
    }
    path.file_name()?.to_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_a_number_only_while_every_open_agrees() {
        let null = Path::new("/dev/null");
        let mut opened = OpenedDevices::default();
        opened.note(null, Some((1, 3)));
        opened.note(null, Some((1, 3)));
        assert_eq!(opened.number(null), Some((1, 3)));

        let mut other = OpenedDevices::default();
        other.note(null, None);
        opened.merge(&other);
        assert_eq!(opened.number(null), None);
        opened.note(null, Some((1, 3)));
        assert_eq!(opened.number(null), None, "a disagreement is never undone");
    }

    #[test]
    fn only_direct_entries_of_the_device_directory_are_kept() {
        let mut opened = OpenedDevices::default();
        for path in ["/dev/pts/0", "/tmp/null", "/dev"] {
            opened.note(Path::new(path), Some((1, 3)));
            assert_eq!(opened.number(Path::new(path)), None, "{path}");
        }
        assert!(opened.is_empty());
    }
}
