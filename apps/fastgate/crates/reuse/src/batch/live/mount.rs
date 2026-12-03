//! A mounted label is reopened from its own mount, without resolving a different spelling.

use super::Failure;
use super::observation::Stat;
use fastgate_answer::{End, LastLink, Refused, Root, Step};
use std::path::Path;

pub(super) fn read<T>(
    base: &Root,
    path: &Path,
    mut at: impl FnMut(&Root, &Path, Stat) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let absolute = base.path().join(path);
    let mut pinned = None;
    for _ in 0..fastgate_tree::MAX_DEPTH {
        let root = pinned.as_ref().unwrap_or(base);
        let below = absolute
            .strip_prefix(root.path())
            .map_err(|_| Failure::Root)?;
        let resolution = root.resolve_mount_after(below, LastLink::Stop, 0);
        if resolution
            .steps
            .iter()
            .any(|step| matches!(step, Step::Link { .. }))
        {
            return Err(Failure::Moved);
        }
        match resolution.end {
            End::Found { label, stamp } if label == below => return at(root, below, Ok(stamp)),
            End::Missing { errno, .. } => return at(root, below, Err(Refused::Errno(errno))),
            End::Crossed { label, .. } if !label.as_os_str().is_empty() => {
                let mount = Root::pin(&root.path().join(label))?;
                if mount.file_system().name() == Some("proc") {
                    return Err(Failure::Root);
                }
                pinned = Some(mount);
            }
            End::Refused { why, .. } => return Err(why.into()),
            _ => return Err(Failure::Moved),
        }
    }
    Err(Failure::Moved)
}
