//! Detached services have no process in the borrower slice. Keep the container IDs with the
//! generation, and use the same clean file credit as admission on each already scheduled sample.
use super::Store;
use fastgate_base::RunId;
use fastgate_schedule::model::{Lease, Ticket};
use std::collections::{BTreeMap, BTreeSet};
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

fn reservation(
    service: &fastgate_schedule::model::Service,
    learned: impl FnOnce() -> Option<u64>,
) -> u64 {
    if service.fixed {
        return service.limit;
    }
    learned().unwrap_or(service.limit).min(service.limit)
}

/// In a snapshot the borrowers still pay their whole reservations. The server pays for any
/// excess exactly once, even while no one borrows it. A lost reading restores its hard limit.
pub(in crate::store) fn account(store: &Store, lease: &mut Lease, record: &super::LaunchRecord) {
    if !lease.kept_service() {
        return;
    }
    let id = lease.ticket.run.as_str();
    let Some(service) = lease.ticket.ask.services.get_mut(id) else {
        return;
    };
    if let Some(fixed) = record.service_fixed {
        service.fixed = fixed;
    }
    let ids = record.containers.as_deref().unwrap_or_default();
    let floor = reservation(service, || {
        if ids.is_empty() {
            return None;
        }
        store.service_reservation(&lease.ticket.who.project, &service.name)
    });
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
        self.sample_with(store, measured)
    }

    fn sample_with(&mut self, store: &Store, measure: impl Fn(&[String]) -> Option<u64>) {
        for (id, name, ids) in &mut self.groups {
            let reading = ids.as_deref().and_then(&measure).or_else(|| {
                // Rebuilds replace the generation while this borrower is running.
                // Do not read its receipt again while the cached cgroups still answer.
                let next = store.launch_record(id).ok()??.containers;
                if next == *ids {
                    return None;
                }
                *ids = next;
                ids.as_deref().and_then(&measure)
            });
            if let Some(used) = reading {
                let peak = self.peaks.entry(name.clone()).or_default();
                *peak = (*peak).max(used);
            }
        }
    }

    pub(crate) fn settle(self, pending: &mut Pending, ticket: &Ticket, exit: Option<i32>) {
        if self.peaks.is_empty() {
            return;
        }
        let used = pending
            .store
            .registered_launch(&ticket.registration())
            .map(|r| r.used_services)
            .unwrap_or_default();
        pending.borrowed = self
            .groups
            .into_iter()
            .filter(|(id, _, _)| used.contains(id.as_str()))
            .map(|(_, name, _)| name)
            .collect();
        pending.exit = exit;
        pending.peaks = self.peaks;
    }
}

/// A start can fail before producing a report. An unconfirmed run can raise a
/// service's charge but cannot age any check's readings.
#[derive(Debug)]
pub(crate) struct Pending {
    store: Store,
    project: String,
    class: fastgate_schedule::model::Class,
    exit: Option<i32>,
    checks: BTreeMap<String, BTreeSet<String>>,
    borrowed: BTreeSet<String>,
    peaks: BTreeMap<String, u64>,
    fresh: BTreeSet<String>,
}

impl crate::Lease {
    pub fn track_service_checks(&mut self, checks: BTreeMap<String, BTreeSet<String>>) {
        let who = &self.record().ticket.who;
        self.service_peaks = Some(Box::new(Pending {
            store: self.store().clone(),
            project: who.project.clone(),
            class: who.class,
            exit: None,
            checks,
            borrowed: BTreeSet::new(),
            peaks: BTreeMap::new(),
            fresh: BTreeSet::new(),
        }));
    }

    pub fn confirm_service_use(&mut self, fresh: BTreeSet<String>) {
        if let Some(mut pending) = self.service_peaks.take() {
            pending.fresh = fresh;
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let none = BTreeSet::new();
        for (name, &peak) in &self.peaks {
            let Some(checks) = self.checks.get(name) else {
                continue;
            };
            let whole = complete(
                self.class,
                self.exit,
                !self.fresh.is_empty(),
                self.borrowed.contains(name),
            );
            let fresh = if whole { &self.fresh } else { &none };
            let _ = self
                .store
                .service_peak(&self.project, name, peak, checks, fresh);
        }
    }
}

fn complete(
    class: fastgate_schedule::model::Class,
    exit: Option<i32>,
    judged: bool,
    borrowed: bool,
) -> bool {
    class == fastgate_schedule::model::Class::Suite
        && matches!(exit, Some(0 | 1))
        && judged
        && borrowed
}
#[cfg(test)]
#[test]
fn idle_service_keeps_the_explicit_or_unlearned_limit() {
    use fastgate_schedule::model::Service;
    for fixed in [true, false] {
        let spec: Service =
            serde_json::from_value(serde_json::json!({"name":"db","limit":4u64<<30,"fixed":fixed}))
                .unwrap();
        assert_eq!(reservation(&spec, || None), 4 << 30, "fixed {fixed}");
        assert_eq!(
            reservation(&spec, || Some(400 << 20)),
            if fixed { 4 << 30 } else { 400 << 20 }
        );
    }
}

#[test]
fn only_a_judged_full_borrower_can_lower_its_charge() {
    use fastgate_schedule::model::Class::{Edit, Suite};
    assert!(complete(Suite, Some(0), true, true));
    assert!(complete(Suite, Some(1), true, true));
    assert!(!complete(Edit, Some(0), true, true));
    assert!(!complete(Suite, Some(1), false, true));
    assert!(!complete(Suite, None, true, true));
    assert!(!complete(Suite, Some(3), true, true));
    assert!(!complete(Suite, Some(0), true, false));
}
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn samples_follow_a_replaced_container_after_an_empty_or_stale_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let id = RunId::new("service").unwrap();
        let publish = |containers| {
            let mut r = crate::store::LaunchRecord::admitted();
            r.containers = Some(containers);
            store
                .write_launch(&store.admission().unwrap(), &id, &r)
                .unwrap();
        };
        let mut meter = Peaks {
            groups: vec![(id.clone(), "db".into(), None)],
            ..Default::default()
        };
        publish(vec!["old".into()]);
        meter.sample_with(&store, |ids| (ids == ["old"]).then_some(80));
        assert_eq!(meter.peaks["db"], 80);
        publish(vec![]);
        meter.sample_with(&store, |_| None);
        publish(vec!["new".into()]);
        meter.sample_with(&store, |ids| (ids == ["new"]).then_some(1800));
        assert_eq!(meter.peaks["db"], 1800);
        publish(vec!["next".into()]);
        meter.sample_with(&store, |ids| (ids == ["next"]).then_some(1900));
        assert_eq!(meter.peaks["db"], 1900);
    }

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
