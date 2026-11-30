//! Admission on the filesystems that receive this run's outputs.

use crate::Store;
use crate::schedule::Reason;
use fast_gate_config::amount::Amount;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use rustix::fs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Policy {
    floor: Amount,
    paths: BTreeSet<PathBuf>,
}

impl Policy {
    pub(crate) fn new(
        floor: Amount,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> io::Result<Option<Self>> {
        if floor.of(100) == 0 {
            return Ok(None);
        }
        let paths = paths
            .into_iter()
            .map(std::path::absolute)
            .collect::<io::Result<_>>()?;
        Ok(Some(Self { floor, paths }))
    }

    pub(crate) fn covers(&self, requested: &Self) -> bool {
        self.floor == requested.floor && requested.paths.is_subset(&self.paths)
    }

    pub fn blocked(&self) -> Option<Reason> {
        self.paths
            .iter()
            .find_map(|path| match Space::read(path, self.floor) {
                Ok(Some(space)) => space.blocked(),
                Ok(None) => None,
                Err(error) => Some(Reason::DiskUnknown {
                    path: path.clone(),
                    why: error.to_string(),
                }),
            })
    }

    pub(crate) fn check(&self) -> fast_gate_diag::Result<()> {
        let Some(reason) = self.blocked() else {
            return Ok(());
        };
        Err(unusable(&reason).unwrap_or_else(|| {
            Box::new(Diagnostic::error(
                &code::WOULD_WAIT,
                crate::view::reason_text(&reason),
            ))
        }))
    }

    pub(crate) fn reclaim(&self, store: &Store) {
        if matches!(self.blocked(), Some(Reason::DiskFloor { .. })) {
            // The RAM build cache is on tmpfs and cannot reclaim space on this disk.
            store.prune_for_space();
        }
    }
}

pub(crate) fn unusable(reason: &Reason) -> Option<Box<Diagnostic>> {
    let code = match reason {
        Reason::DiskImpossible { .. } => &code::NEVER_FITS,
        Reason::DiskUnknown { .. } => &code::MACHINE_UNREADABLE,
        _ => return None,
    };
    Some(Box::new(Diagnostic::error(
        code,
        crate::view::reason_text(reason),
    )))
}

#[derive(Clone, Debug, Serialize)]
pub struct Space {
    pub path: PathBuf,
    pub filesystem_device: u64,
    pub total: u64,
    pub available: u64,
    pub floor: u64,
}

impl Space {
    pub fn read(path: &Path, floor: Amount) -> io::Result<Option<Self>> {
        let probe = existing(path)?;
        if fs::statfs(probe)?.f_type == 0x0102_1994 {
            return Ok(None);
        }
        let stat = fs::statvfs(probe)?;
        let bytes = |blocks: u64| {
            blocks
                .checked_mul(stat.f_frsize)
                .ok_or_else(|| io::Error::other("filesystem capacity overflowed"))
        };
        let total = bytes(stat.f_blocks)?;
        Ok(Some(Self {
            path: path.to_path_buf(),
            filesystem_device: std::fs::metadata(probe)?.dev(),
            total,
            available: bytes(stat.f_bavail)?,
            floor: floor.of(total),
        }))
    }

    fn blocked(self) -> Option<Reason> {
        if self.floor > self.total {
            return Some(Reason::DiskImpossible {
                path: self.path,
                capacity: self.total,
                floor: self.floor,
            });
        }
        (self.available < self.floor).then_some(Reason::DiskFloor {
            path: self.path,
            available: self.available,
            floor: self.floor,
        })
    }
}

fn existing(path: &Path) -> io::Result<&Path> {
    for candidate in path.ancestors() {
        match std::fs::metadata(candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A symlink without a known destination cannot prove its output filesystem.
                if candidate.symlink_metadata().is_ok() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(
        "no existing ancestor for this output path",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_threshold_is_inclusive() {
        let path = Path::new("/out");
        let at = Space {
            path: path.into(),
            filesystem_device: 1,
            total: 100,
            available: 5,
            floor: 5,
        };
        let below = Space {
            available: 4,
            ..at.clone()
        };
        assert!(at.blocked().is_none());
        assert!(matches!(
            below.blocked(),
            Some(Reason::DiskFloor {
                available: 4,
                floor: 5,
                ..
            })
        ));
    }

    #[test]
    fn a_dangling_output_link_does_not_use_its_parents_space() {
        let temp = tempfile::tempdir().expect("temp");
        let path = temp.path().join("target");
        std::os::unix::fs::symlink(temp.path().join("absent"), &path).expect("link");
        let policy = Policy::new(Amount::Percent(5), [path.clone()])
            .expect("policy")
            .expect("enabled");
        assert!(
            matches!(policy.blocked(), Some(Reason::DiskUnknown { path: found, .. }) if found == path)
        );
    }
}
