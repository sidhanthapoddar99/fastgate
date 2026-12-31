//! Detached services have no process in the borrower slice. Keep the container IDs with the
//! generation, and use the same clean file credit as admission on each already scheduled sample.
use super::Store;
use fastgate_base::RunId;
use fastgate_schedule::model::{Lease, Ticket};
use std::collections::BTreeMap;
use std::path::Path;

fn usage(root: &Path, ids: &[String], floor: u64) -> Option<u64> {
    let one = |id: &String| {
        if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let scope = root.join(format!("system.slice/docker-{id}.scope"));
        let dir = if scope.is_dir() {
            scope
        } else {
            root.join("docker").join(id)
        };
        // Admission already charges at least the floor. If the whole group fits in it,
        // even without cache credit, only the history sampler needs a precise reading.
        if floor > 0 && ids.len() == 1 {
            use fastgate_base::kernel_files::{count, limit};
            let current = std::fs::read_to_string(dir.join("memory.current")).ok()?;
            if count(&current)? <= floor {
                let max = std::fs::read_to_string(dir.join("memory.max")).ok()?;
                limit(&max)??;
                return Some(floor);
            }
        }
        crate::machine::units::systemd::memory_sample::read(&dir)
            .ok()?
            .map(|memory| memory.used)
    };
    ids.iter()
        .try_fold(0u64, |total, id| total.checked_add(one(id)?))
        .filter(|n| *n > 0)
}

fn measured(ids: &[String]) -> Option<u64> {
    usage(Path::new(crate::machine::CGROUP_ROOT), ids, 0)
}

/// In a snapshot the borrowers still pay their whole reservations. The server pays for any
/// excess exactly once, even while no one borrows it. A lost reading restores its hard limit.
pub(in crate::store) fn account(lease: &mut Lease, ids: &[String]) {
    if !lease.kept_service() {
        return;
    }
    let id = lease.ticket.run.as_str();
    let Some(service) = lease.ticket.ask.services.get(id) else {
        return;
    };
    let floor = crate::history::SERVICE_FLOOR.min(service.limit);
    let charge = usage(Path::new(crate::machine::CGROUP_ROOT), ids, floor)
        .unwrap_or(service.limit)
        .max(floor);
    lease.grant.memory = charge;
    *lease
        .ticket
        .ask
        .shared_memory
        .get_mut(id)
        .expect("kept allowance") = charge;
}

/// One high-water mark per service per run, including all its borrowers.
#[derive(Default)]
pub(crate) struct Peaks {
    groups: Vec<(RunId, String, Option<Vec<String>>)>,
    peaks: BTreeMap<String, u64>,
}

impl Peaks {
    pub(crate) fn new(ticket: &Ticket) -> Self {
        let groups = ticket
            .ask
            .services
            .iter()
            .filter_map(|(id, service)| {
                ticket.ask.shared_memory.contains_key(id).then_some(())?;
                Some((RunId::new(id).ok()?, service.name.clone(), None))
            })
            .collect();
        Self {
            groups,
            ..Self::default()
        }
    }

    pub(crate) fn sample(&mut self, store: &Store) {
        for (id, name, ids) in &mut self.groups {
            if ids.is_none()
                && let Ok(Some(record)) = store.launch_record(id)
            {
                *ids = record.containers;
            }
            if let Some(used) = ids.as_deref().and_then(measured) {
                let peak = self.peaks.entry(name.clone()).or_default();
                *peak = (*peak).max(used);
            }
        }
    }

    pub(crate) fn finish(self, store: &Store, project: &str) {
        for (name, peak) in self.peaks {
            let _ = store.service_peak(project, &name, peak);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn a_service_jump_counts_its_working_memory_not_clean_cache() {
        let dir = tempfile::tempdir().unwrap();
        let ids = ["a".repeat(64)];
        let group = dir
            .path()
            .join(format!("system.slice/docker-{}.scope", ids[0]));
        std::fs::create_dir_all(&group).unwrap();
        for (key, value) in [
            ("memory.min", "0"),
            ("memory.low", "0"),
            ("memory.max", "4096"),
            ("memory.current", "2000"),
            (
                "memory.stat",
                "anon 900\nfile 1100\nshmem 0\nfile_mapped 0\nunevictable 0\nactive_file 100\ninactive_file 1000\nfile_dirty 0\nfile_writeback 0\n",
            ),
        ] {
            std::fs::write(group.join(key), value).unwrap();
        }
        assert_eq!(usage(dir.path(), &ids, 0), Some(1000));
        std::fs::write(group.join("memory.current"), "4000").unwrap();
        assert_eq!(usage(dir.path(), &ids, 0), Some(3000));
        assert_eq!(
            std::fs::read_to_string(group.join("memory.max")).unwrap(),
            "4096"
        );
        assert_eq!(
            usage(dir.path(), &[ids[0].clone(), "b".repeat(64)], 0),
            None
        );
    }
}
