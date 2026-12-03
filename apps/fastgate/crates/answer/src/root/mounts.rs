//! Which file systems qualify for strict answers, read from the mount table.

use rustix::fd::BorrowedFd;
use rustix::fs::{AtFlags, StatxFlags, statx};
use std::{
    fs::File,
    io::{BufRead, BufReader},
};

const MOUNT_TABLE: &str = "/proc/self/mountinfo";

/// The file systems whose stamps and directory times have been shown to move on every change,
/// so their answers can be strict.
const QUALIFIED: [&str; 4] = ["ext4", "xfs", "btrfs", "tmpfs"];

/// The file system a root lies on. Answers on any file system work, but those on one outside the
/// qualified list, overlay included, carry an operational-only reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSystem {
    name: Option<String>,
    reason: Option<String>,
}

impl FileSystem {
    /// The file system of the mount that holds `dir`, found in this process's mount table.
    pub(crate) fn of(dir: BorrowedFd<'_>) -> Self {
        let id = match statx(dir, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) {
            Ok(stat) if stat.stx_mask & StatxFlags::MNT_ID.bits() != 0 => stat.stx_mnt_id,
            Ok(_) => return Self::unknown("statx gave no mount ID"),
            Err(errno) => return Self::unknown(&format!("statx failed: {errno}")),
        };
        match File::open(MOUNT_TABLE) {
            Ok(table) => Self::from_table(id, BufReader::new(table)),
            Err(error) => Self::unknown(&format!("{MOUNT_TABLE}: {error}")),
        }
    }

    /// The file system of mount `id` in a table in the form of `/proc/self/mountinfo`.
    pub(crate) fn from_table(id: u64, table: impl BufRead) -> Self {
        match file_system_type(id, table) {
            Some(name) => Self::named(name),
            None => Self::unknown(&format!("mount {id} is not in {MOUNT_TABLE}")),
        }
    }

    fn named(name: String) -> Self {
        let reason = (!QUALIFIED.contains(&name.as_str())).then(|| {
            format!(
                "{name} is not a file system qualified for strict answers; only {} are",
                QUALIFIED.join(", ")
            )
        });
        Self {
            name: Some(name),
            reason,
        }
    }

    fn unknown(why: &str) -> Self {
        Self {
            name: None,
            reason: Some(format!("the file system could not be identified: {why}")),
        }
    }

    /// The file system's type as the mount table names it, such as `ext4`.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Kernel-managed file trees require an explicit pseudo-filesystem answerer.
    pub fn is_pseudo(&self) -> bool {
        matches!(self.name(), Some("proc" | "sysfs" | "cgroup" | "cgroup2"))
    }

    /// Why answers on this file system belong in the operational lane, or `None` when it qualifies
    /// for strict answers.
    pub fn operational_reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

/// The type field of mount `id`: the first field after the lone `-` that ends the optional fields.
fn file_system_type(id: u64, table: impl BufRead) -> Option<String> {
    let prefix = format!("{id} ");
    for line in table.split(b'\n') {
        let line = line.ok()?;
        if !line.starts_with(prefix.as_bytes()) {
            continue;
        }
        let mut fields = line.split(|b| *b == b' ');
        fields.find(|field| *field == b"-")?;
        let name = fields.next().filter(|name| !name.is_empty())?;
        return String::from_utf8(name.to_vec()).ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &[u8] = b"\
46 1 259:10 / / rw,relatime shared:1 - ext4 /dev/nvme2n1p2 rw
36 46 0:31 / /run rw,nosuid,nodev shared:13 - tmpfs tmpfs rw,size=25843964k
90 46 0:50 / /merged rw,relatime - overlay overlay rw,lowerdir=/l,upperdir=/u,workdir=/w
91 46 0:51 / /data rw master:3 propagate_from:2 - xfs /dev/sdb1 rw
92 46 0:52 / /pool rw - btrfs /dev/sdc1 rw
93 46 0:53 / /net rw - nfs4 server:/export rw
";

    fn of(id: u64) -> FileSystem {
        FileSystem::from_table(id, TABLE)
    }

    #[test]
    fn the_qualified_file_systems_have_no_reason() {
        for (id, name) in [(46, "ext4"), (36, "tmpfs"), (91, "xfs"), (92, "btrfs")] {
            assert_eq!(of(id).name(), Some(name));
            assert_eq!(of(id).operational_reason(), None, "{name}");
        }
    }

    #[test]
    fn overlay_is_reported_with_an_operational_only_reason() {
        let overlay = of(90);
        assert_eq!(overlay.name(), Some("overlay"));
        let reason = overlay
            .operational_reason()
            .expect("overlay is operational-only");
        assert!(reason.starts_with("overlay is not"), "{reason}");
        assert!(
            of(93).operational_reason().is_some(),
            "nfs4 is operational-only"
        );
    }

    #[test]
    fn an_unknown_mount_is_operational_with_its_reason() {
        let unknown = of(7);
        assert_eq!(unknown.name(), None);
        assert!(unknown.operational_reason().unwrap().contains("mount 7"));
        let broken = FileSystem::from_table(46, &b"46 1 259:10 / / rw no separator\n"[..]);
        assert_eq!(broken.name(), None);
    }

    #[test]
    fn this_process_can_name_its_working_folders_file_system() {
        let here = File::open(".").unwrap();
        let file_system = FileSystem::of(rustix::fd::AsFd::as_fd(&here));
        assert!(file_system.name().is_some(), "{file_system:?}");
    }
}
