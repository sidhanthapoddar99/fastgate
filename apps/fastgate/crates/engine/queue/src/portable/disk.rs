//! Check the filesystem containing each requested output.

use fastgate_base::amount::Amount;
use fastgate_schedule::model::DiskPolicy;
use fastgate_schedule::schedule::Reason;
use serde::Serialize;
use std::time::{Duration, Instant};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

static DISK_IO: fastgate_base::io_pool::IoPool =
    fastgate_base::io_pool::IoPool::new("portable-disk");
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// The disk policy that keeps `floor` free on each of `paths`, made absolute against the current
/// folder; `None` when the floor is zero or no path is named.
pub(crate) fn policy(
    floor: Amount,
    paths: impl IntoIterator<Item = PathBuf>,
) -> io::Result<Option<DiskPolicy>> {
    if floor.of(100) == 0 {
        return Ok(None);
    }
    let paths = paths
        .into_iter()
        .map(std::path::absolute)
        .collect::<io::Result<BTreeSet<_>>>()?;
    Ok((!paths.is_empty()).then(|| DiskPolicy::new(floor, paths)))
}

/// Why `policy`'s filesystems keep a run from starting now, from a reading bounded in time.
pub fn blocked(policy: &DiskPolicy) -> Option<Reason> {
    let owned = policy.clone();
    match DISK_IO.run(Instant::now() + PROBE_TIMEOUT, move || {
        Ok(blocked_now(&owned))
    }) {
        Ok(blockage) => blockage,
        Err(error) => policy.paths().first().map(|path| Reason::DiskUnknown {
            path: path.clone(),
            why: error.to_string(),
        }),
    }
}

fn blocked_now(policy: &DiskPolicy) -> Option<Reason> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    policy.paths().iter().find_map(|path| match &disks {
        Ok(disks) => match Space::on(disks, path, policy.floor()) {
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

/// Whether a filesystem `policy` names is below its floor, so freeing space may let the run start.
pub fn needs_reclamation(policy: &DiskPolicy) -> bool {
    matches!(blocked(policy), Some(Reason::DiskFloor { .. }))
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
