//! Check the filesystem containing each requested output.

use crate::schedule::Reason;
use fastgate_base::amount::Amount;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

static DISK_IO: fastgate_exec::io_pool::IoPool =
    fastgate_exec::io_pool::IoPool::new("portable-disk");
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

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
            .collect::<io::Result<BTreeSet<_>>>()?;
        Ok((!paths.is_empty()).then_some(Self { floor, paths }))
    }

    pub fn blocked(&self) -> Option<Reason> {
        let policy = self.clone();
        match DISK_IO.run(Instant::now() + PROBE_TIMEOUT, move || {
            Ok(policy.blocked_now())
        }) {
            Ok(blockage) => blockage,
            Err(error) => self.paths.first().map(|path| Reason::DiskUnknown {
                path: path.clone(),
                why: error.to_string(),
            }),
        }
    }

    fn blocked_now(&self) -> Option<Reason> {
        let disks = sysinfo::Disks::new_with_refreshed_list();
        self.paths.iter().find_map(|path| match &disks {
            Ok(disks) => match Space::on(disks, path, self.floor) {
                Ok(space) if space.floor > space.total => Some(Reason::DiskImpossible {
                    path: path.clone(),
                    capacity: space.total,
                    floor: space.floor,
                }),
                Ok(space) if space.available < space.floor => Some(Reason::DiskFloor {
                    path: path.clone(),
                    available: space.available,
                    floor: space.floor,
                }),
                Ok(_) => None,
                Err(error) => Some(Reason::DiskUnknown {
                    path: path.clone(),
                    why: error.to_string(),
                }),
            },
            Err(error) => Some(Reason::DiskUnknown {
                path: path.clone(),
                why: error.to_string(),
            }),
        })
    }

    pub fn needs_reclamation(&self) -> bool {
        matches!(self.blocked(), Some(Reason::DiskFloor { .. }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Space {
    pub path: PathBuf,
    pub filesystem_device: u64,
    pub total: u64,
    #[serde(skip_serializing)]
    pub user_capacity_ceiling: u64,
    pub available: u64,
    pub floor: u64,
}

impl Space {
    pub fn read(path: &Path, floor: Amount) -> io::Result<Option<Self>> {
        let path = path.to_owned();
        DISK_IO.run(Instant::now() + PROBE_TIMEOUT, move || {
            let disks = sysinfo::Disks::new_with_refreshed_list().map_err(io::Error::other)?;
            Self::on(&disks, &path, floor).map(Some)
        })
    }

    fn on(disks: &sysinfo::Disks, path: &Path, floor: Amount) -> io::Result<Self> {
        let mut existing = path;
        let canonical = loop {
            match existing.canonicalize() {
                Ok(path) => break path,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    match existing.symlink_metadata() {
                        Ok(_) => return Err(error),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                    }
                    existing = existing.parent().ok_or(error)?;
                }
                Err(error) => return Err(error),
            }
        };
        let id = fastgate_base::fs::file::id_following(&canonical)?;
        let disk = disks
            .iter()
            .filter_map(|disk| {
                let mount = disk.mount_point().canonicalize().ok()?;
                canonical
                    .starts_with(&mount)
                    .then_some((mount.components().count(), disk))
            })
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, disk)| disk)
            .ok_or_else(|| {
                io::Error::other("the kernel did not report this filesystem's capacity")
            })?;
        let total = disk.total_space();
        if total == 0 {
            return Err(io::Error::other(
                "the kernel returned zero filesystem capacity",
            ));
        }
        Ok(Self {
            path: path.to_owned(),
            filesystem_device: id.device,
            total,
            user_capacity_ceiling: total,
            available: disk.available_space(),
            floor: floor.of(total),
        })
    }
}

#[derive(Debug, Default)]
pub struct DiskProbes {
    _private: (),
}
