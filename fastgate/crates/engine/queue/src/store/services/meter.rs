//! Detached services have no process in the borrower slice. Keep the container IDs with the
//! generation, and use the same clean file credit as admission on each already scheduled sample.
use super::{Scan, Store};
use fastgate_base::RunId;
use fastgate_schedule::model::{Lease, Ticket};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn groups(root: &Path, ids: &[String]) -> Option<Vec<PathBuf>> {
    ids.iter()
        .map(|id| {
            if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let scope = root.join(format!("system.slice/docker-{id}.scope"));
            Some(if scope.is_dir() {
                scope
            } else {
                root.join("docker").join(id)
            })
        })
        .collect()
}

fn usage(dirs: &[PathBuf], floor: u64) -> Option<u64> {
    let one = |dir: &Path| {
        // Admission already charges at least the floor. If the whole group fits in it,
        // even without cache credit, only the history sampler needs a precise reading.
        if floor > 0 && dirs.len() == 1 {
            use fastgate_base::kernel_files::{count, limit};
            let current = std::fs::read_to_string(dir.join("memory.current")).ok()?;
            if count(&current)? <= floor {
                let max = std::fs::read_to_string(dir.join("memory.max")).ok()?;
                limit(&max)??;
                return Some(floor);
            }
        }
        crate::machine::units::systemd::memory_sample::read(dir)
            .ok()?
            .map(|memory| memory.used)
    };
    dirs.iter()
        .try_fold(0u64, |total, dir| total.checked_add(one(dir)?))
        .filter(|n| *n > 0)
}

fn measured(ids: &[String]) -> Option<u64> {
    usage(&groups(Path::new(crate::machine::CGROUP_ROOT), ids)?, 0)
}

fn reservation(
    service: &fastgate_schedule::model::Service,
    learned: impl FnOnce() -> Option<u64>,
) -> u64 {
    if service.fixed {
        return service.limit;
    }
    let unlearned = service.reservation.unwrap_or(service.limit);
    learned().unwrap_or(unlearned).min(service.limit)
}

/// In a snapshot the borrowers still pay their whole reservations. The server pays for any
/// excess exactly once, even while no one borrows it. While the containers are not known yet,
/// the reservation counts; once known, a lost reading restores the hard limit.
pub(in crate::store) fn account(
    store: &Store,
    lease: &mut Lease,
    record: &super::LaunchRecord,
    scan: &mut Scan,
) {
    account_at(
        store,
        lease,
        record,
        Path::new(crate::machine::CGROUP_ROOT),
        scan,
    );
}

fn account_at(
    store: &Store,
    lease: &mut Lease,
    record: &super::LaunchRecord,
    cgroup_root: &Path,
    scan: &mut Scan,
) {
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
    let floor = reservation(service, || {
        // Nothing is learned from a service whose containers are not known.
        record.containers.as_deref().filter(|ids| !ids.is_empty())?;
        store.service_reservation(
            &lease.ticket.who.project,
            &service.name,
            record.service_reading.as_ref(),
        )
    });
    let charge = match record.containers.as_deref() {
        None => floor,
        Some(ids) => service_usage(scan, &lease.ticket.run, cgroup_root, ids, floor)
            .unwrap_or(service.limit)
            .max(floor),
    };
    lease.grant.memory = charge;
    *lease
        .ticket
        .ask
        .shared_memory
        .get_mut(id)
        .expect("kept allowance") = charge;
}

fn service_usage(
    scan: &mut Scan,
    run: &RunId,
    root: &Path,
    ids: &[String],
    floor: u64,
) -> Option<u64> {
    let dirs = groups(root, ids)?;
    let used = usage(&dirs, floor)?;
    // One container can pay down only one promise, even with repeated receipts.
    for dir in dirs {
        scan.service_groups
            .entry(dir)
            .or_insert_with(|| run.clone());
    }
    Some(used)
}

/// One high-water mark per service per run, including all its borrowers.
#[derive(Default)]
pub(crate) struct Peaks {
    groups: Vec<Group>,
    peaks: BTreeMap<String, u64>,
}

struct Group {
    id: RunId,
    name: String,
    ids: Option<Vec<String>>,
    saved: Option<crate::history::service::Reading>,
}

impl Peaks {
    pub(crate) fn new(ticket: &Ticket) -> Self {
        let groups = ticket
            .ask
            .services
            .iter()
            .filter_map(|(id, service)| {
                ticket.ask.shared_memory.contains_key(id).then_some(())?;
                Some(Group {
                    id: RunId::new(id).ok()?,
                    name: service.name.clone(),
                    ids: None,
                    saved: None,
                })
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
        for Group {
            id,
            name,
            ids,
            saved,
        } in &mut self.groups
        {
            let reading = ids.as_deref().and_then(&measure).or_else(|| {
                // Rebuilds replace the generation while this borrower is running.
                // Do not read its receipt again while the cached cgroups still answer.
                let record = store.launch_record(id).ok()??;
                *saved = record.service_reading;
                let next = record.containers;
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

    /// Only a pinned service was actually used. A borrowed service counts once,
    /// even when several checks shared it or the worker stopped without a report.
    pub(crate) fn settle(mut self, store: &Store, ticket: &Ticket) {
        if self.peaks.is_empty() {
            return;
        }
        let Ok(launch) = store.registered_launch(&ticket.registration()) else {
            return;
        };
        let day = crate::history::service::today();
        for Group {
            id, name, saved, ..
        } in self.groups
        {
            if launch.used_services.contains(id.as_str())
                && let Some(peak) = self.peaks.remove(&name)
                && let Ok(Some(reading)) = store.service_peak(&ticket.who.project, &name, day, peak)
                && saved.as_ref() != Some(&reading)
                && let Ok(Some(lease)) = store.read_lease(&store.lease_path(&id))
                && lease.kept_service()
            {
                // Admission reads the receipt anyway. Keep a stale or missing hint
                // harmless when collection wins the race with this update.
                let _ = store.update_services(&lease.ticket.registration(), false, |record| {
                    record.service_reading = Some(reading.clone());
                    Ok(())
                });
            }
        }
    }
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
    let with_start: Service = serde_json::from_value(
        serde_json::json!({"name":"db","limit":6u64<<30,"reservation":3u64<<30}),
    )
    .unwrap();
    assert_eq!(reservation(&with_start, || None), 3 << 30);
    assert_eq!(reservation(&with_start, || Some(400 << 20)), 400 << 20);
    let fixed_start = Service {
        fixed: true,
        ..with_start
    };
    assert_eq!(reservation(&fixed_start, || None), 6 << 30);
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
            groups: vec![Group {
                id: id.clone(),
                name: "db".into(),
                ids: None,
                saved: None,
            }],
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
        let usage = |root: &Path, ids: &[String]| super::usage(&groups(root, ids)?, 0);
        assert_eq!(usage(dir.path(), &ids), Some(1000));
        std::fs::write(group.join("memory.current"), "4000").unwrap();
        assert_eq!(usage(dir.path(), &ids), Some(3000));
        assert_eq!(
            std::fs::read_to_string(group.join("memory.max")).unwrap(),
            "4096"
        );
        assert_eq!(usage(dir.path(), &[ids[0].clone(), "b".repeat(64)]), None);
    }

    fn kept_lease(id: &str, project: &str, limit: u64, res: Option<u64>) -> Lease {
        let mut ticket = Ticket::fixture(id, 0, 0);
        ticket.who.project = project.into();
        ticket.ask.shared_memory.insert(id.into(), limit);
        ticket.ask.services.insert(
            id.into(),
            fastgate_schedule::model::Service {
                fixed: false,
                name: "store.db".into(),
                limit,
                reservation: res,
            },
        );
        Lease {
            ticket,
            grant: fastgate_schedule::model::Grant {
                start: None,
                reserve: None,
                threads: 0,
                memory: limit,
                at_ms: 0,
                order: None,
            },
            kept: None,
        }
    }

    fn write_cgroup(root: &Path, id: &str, max: u64, anon: u64) {
        let group = root.join(format!("system.slice/docker-{id}.scope"));
        std::fs::create_dir_all(&group).unwrap();
        std::fs::write(group.join("memory.min"), "0").unwrap();
        std::fs::write(group.join("memory.low"), "0").unwrap();
        std::fs::write(group.join("memory.max"), max.to_string()).unwrap();
        std::fs::write(group.join("memory.current"), anon.to_string()).unwrap();
        std::fs::write(
            group.join("memory.stat"),
            format!("anon {anon}\nfile 0\nshmem 0\nfile_mapped 0\nunevictable 0\nactive_file 0\ninactive_file 0\nfile_dirty 0\nfile_writeback 0\n"),
        )
        .unwrap();
    }

    use fastgate_schedule::schedule::Live;

    fn live(lease: Lease) -> Live {
        Live {
            lease,
            memory_now: None,
            held: 0,
            in_limits: 0,
            promised: None,
            remaining_threads: None,
            cpu_threads: None,
            cpu_us: None,
            age_ms: 0,
            grown_ms: None,
            narrowed_at_ms: None,
            slice: None,
        }
    }

    mod credit;

    fn admits_next(a: &Lease, b: &Lease, need: u64) -> bool {
        use fastgate_schedule::schedule::{Patience, Verdict, Waiter};
        const GIB: u64 = 1 << 30;
        let machine = fastgate_schedule::model::Machine::fixed(8, 10 * GIB, 10 * GIB);
        let mut limits = fastgate_schedule::model::Limits::fixture(0);
        limits.reserve_memory = Some(fastgate_base::amount::Amount::Count(0));
        limits.memory_floor = fastgate_base::amount::Amount::Count(0);
        let budget = limits.budget(&machine).unwrap();
        let live = [a.clone(), b.clone()].map(live);
        let next = Waiter {
            ticket: Ticket::fixture("next", 1, need),
            bounds: Vec::new(),
            patience: Patience::None,
        };
        let plan = fastgate_schedule::schedule::plan(&budget, &machine, &live, &[next], 0);
        plan.entries
            .iter()
            .any(|(_, v)| matches!(v, Verdict::Granted { .. }))
    }

    #[test]
    fn account_charges_reservation_until_known_and_raises_when_a_server_grows_to_5_gib() {
        const GIB: u64 = 1 << 30;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("q")).unwrap();
        let cgroups = dir.path().join("cg");
        let mut scan = crate::store::Scan::default();
        let cid = "a".repeat(64);
        write_cgroup(&cgroups, &cid, 6 * GIB, 2 * GIB);

        // Containers unknown (None): reservation counts (3 GiB), older lease counts limit (6 GiB).
        let mut s1 = kept_lease("svc1", "p1", 6 * GIB, Some(3 * GIB));
        let mut s2 = kept_lease("svc2", "p2", 6 * GIB, Some(3 * GIB));
        let mut legacy = kept_lease("old", "p3", 6 * GIB, None);
        let mut rec = crate::store::LaunchRecord::admitted();
        account_at(&store, &mut s1, &rec, &cgroups, &mut scan);
        account_at(&store, &mut s2, &rec, &cgroups, &mut scan);
        account_at(&store, &mut legacy, &rec, &cgroups, &mut scan);
        assert_eq!(
            (s1.grant.memory, s2.grant.memory, legacy.grant.memory),
            (3 * GIB, 3 * GIB, 6 * GIB)
        );

        // Known but empty/unreadable containers restore the hard limit (6 GiB).
        rec.containers = Some(vec![]);
        let mut unreadable = kept_lease("bad", "p4", 6 * GIB, Some(3 * GIB));
        account_at(&store, &mut unreadable, &rec, &cgroups, &mut scan);
        assert_eq!(unreadable.grant.memory, 6 * GIB);

        // Two servers at 3 GiB each fit on 10 GiB with a 3 GiB next run; when s1 grows to 5 GiB,
        // the next run that needs 3 GiB waits.
        rec.containers = Some(vec![cid.clone()]);
        account_at(&store, &mut s1, &rec, &cgroups, &mut scan);
        assert_eq!(s1.grant.memory, 3 * GIB);
        assert!(admits_next(&s1, &s2, 3 * GIB), "3 + 3 + 3 <= 10 GiB fits");

        write_cgroup(&cgroups, &cid, 6 * GIB, 5 * GIB);
        account_at(&store, &mut s1, &rec, &cgroups, &mut scan);
        assert_eq!(s1.grant.memory, 5 * GIB);
        assert!(
            !admits_next(&s1, &s2, 3 * GIB),
            "5 + 3 + 3 > 10 GiB must wait"
        );
    }
}
