//! A recursive read-only bind can retain an uninspectable writable submount.

use super::{mount_path, pinned, private_entry};
use crate::sandbox::launch::writes::mounts::visible_mount;
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

pub(super) fn mounts(hide_tmp: bool) -> io::Result<BTreeSet<PathBuf>> {
    let bytes = std::fs::read("/proc/self/mountinfo")?;
    let mut masked = BTreeSet::<PathBuf>::new();
    for line in bytes
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let fields: Vec<_> = line.split(|&byte| byte == b' ').collect();
        let [id, _, _, _, point, ..] = fields.as_slice() else {
            return Err(io::Error::other("the host mount table was malformed"));
        };
        let path = mount_path(point)?;
        if path.starts_with("/dev")
            || path.starts_with("/proc")
            || hide_tmp && path.starts_with("/tmp")
        {
            continue;
        }
        // A private entry is omitted by the projector, including its submounts.
        // Split through to it if it would otherwise be inside a recursive bind.
        if let Some(private) = path
            .ancestors()
            .filter(|p| p.file_name().is_some_and(private_entry))
            .last()
        {
            masked.insert(private.to_owned());
        } else if !masked.iter().any(|root| path.starts_with(root))
            && let Err(why) = visible_mount(id, &path)
        {
            let root = mask_root(&path).ok_or_else(|| {
                io::Error::other(format!(
                    "cannot mask the unverified mount `{}`: {why}",
                    path.display()
                ))
            })?;
            masked.insert(root.to_owned());
        }
    }
    Ok(masked)
}

// The projector enumerates the mask's parent and leaves this entry out. If
// the mount path goes through an unsearchable directory, omit that directory.
fn mask_root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|candidate| {
        candidate
            .parent()
            .is_some_and(|parent| pinned(candidate).is_ok() && std::fs::read_dir(parent).is_ok())
    })
}
