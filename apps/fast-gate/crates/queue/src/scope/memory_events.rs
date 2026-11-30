//! A slice can attest its descendants' cap hits only with hierarchical memory events.

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, StatxFlags, statx};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

const OPTION: &str = "memory_localevents";

pub(super) fn require_hierarchical(slice: &OwnedFd, dir: &Path) -> Result<(), String> {
    let check = || {
        let slice = slice.try_clone()?;
        crate::bounded_io::with_deadline(move || {
            let mount = statx(&slice, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
            if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
                return Err(io::Error::other("the slice's mount ID is unavailable"));
            }
            let table = File::open("/proc/self/mountinfo")?;
            check_mount(mount.stx_mnt_id, BufReader::new(table))
        })
    };
    check().map_err(|why| {
        format!(
            "{}: hierarchical cgroup2 memory events could not be verified (mount option {OPTION}): {why}",
            dir.display(),
        )
    })
}

pub(super) fn check_mount(mount: u64, table: impl BufRead) -> io::Result<()> {
    let entry = crate::mountinfo::entry(mount, table)?
        .ok_or_else(|| io::Error::other("the slice's mount ID is missing from mountinfo"))?;
    let options = super_options(&entry)
        .ok_or_else(|| io::Error::other("the slice's cgroup2 super options are unavailable"))?;
    if options
        .split(|&byte| byte == b',')
        .any(|option| option == OPTION.as_bytes())
    {
        return Err(io::Error::other(format!(
            "{OPTION} hides descendant cap events"
        )));
    }
    Ok(())
}

fn super_options(entry: &[u8]) -> Option<&[u8]> {
    // Procfs terminates complete records with a newline.
    entry.strip_suffix(b"\n")?;
    let mut fields = crate::mountinfo::filesystem_fields(entry)?;
    let (kind, source, options) = (fields.next()?, fields.next()?, fields.next()?);
    (kind == b"cgroup2"
        && !source.is_empty()
        && !options.split(|&byte| byte == b',').any(<[u8]>::is_empty)
        && fields.next().is_none())
    .then_some(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slice_mount_with_local_only_events_is_refused() {
        let table = concat!(
            "12 1 0:32 / /sys/fs/cgroup rw shared:7 - cgroup2 cgroup2 ",
            "rw,nsdelegate,memory_localevents,memory_recursiveprot\n",
            "123 1 0:32 / /other rw - cgroup2 none rw,nsdelegate\n",
        )
        .as_bytes();
        let error = check_mount(12, table).expect_err("the slice can hide a scope cap hit");
        assert!(error.to_string().contains(OPTION), "{error}");
        check_mount(123, table).expect("the other mount has hierarchical events");
    }

    #[test]
    fn the_slice_needs_a_complete_cgroup2_mount_entry() {
        for table in [
            "123 1 0:32 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw\n",
            "12 1 0:32 / /sys/fs/cgroup rw - cgroup cgroup rw\n",
            "12 1 0:32 / /sys/fs/cgroup rw - cgroup2 cgroup2\n",
            "12 1 0:32 / /sys/fs/cgroup rw - cgroup2 cgroup2 rw",
        ] {
            check_mount(12, table.as_bytes()).expect_err("no verified super options");
        }
    }
}
