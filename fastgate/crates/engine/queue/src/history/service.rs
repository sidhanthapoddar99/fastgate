//! One high-water mark per day the project used a service, shared across worktrees.
use super::*;
use fastgate_base::{fs::inspect::Identity, sync::lock};
use std::collections::BTreeMap;

pub(crate) type Reading = (Identity, Option<u64>);

fn revision(path: &Path) -> Option<Identity> {
    Identity::from_path(path, &std::fs::symlink_metadata(path).ok()?).ok()
}

const SERVICE_FLOOR: u64 = 256 << 20;
const LEARN_AFTER: u8 = 10;
const USED_DAYS: usize = 7;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Usage {
    /// Saturate at the threshold so a lower peak today needs no write.
    uses: u8,
    days: BTreeMap<u64, u64>,
}

pub(crate) fn today() -> u64 {
    fastgate_base::time::now_ms() / 86_400_000
}

impl Usage {
    /// Count the borrower once when it settles, even if it also reports a kill.
    /// A smaller sample from that run cannot hide the limit that stopped it.
    pub(super) fn killed(&mut self, limit: u64) {
        self.record(today(), limit);
        self.uses = 0;
    }

    fn record(&mut self, day: u64, peak: u64) -> bool {
        let high = self.days.entry(day).or_default();
        if self.uses >= LEARN_AFTER && *high >= peak {
            return false;
        }
        self.uses = self.uses.saturating_add(1).min(LEARN_AFTER);
        *high = (*high).max(peak);
        if self.days.len() > USED_DAYS {
            self.days.pop_first();
        }
        true
    }
}

fn reserved(peaks: &Peaks) -> Option<u64> {
    let usage = peaks.service.as_ref().filter(|u| u.uses >= LEARN_AFTER)?;
    let peak = *usage.days.values().max()?;
    Some(round_mib(with_headroom(peak)).max(SERVICE_FLOOR))
}

impl Store {
    /// One read for the last kill and the recent daily peaks. Ordinary use needs no host probe.
    pub fn service_budget(
        &self,
        project: &str,
        service: &str,
        machine: impl FnOnce() -> Option<u64>,
    ) -> fastgate_diag::Result<(Option<u64>, Option<u64>)> {
        let path = self.service_peaks_file(project, service);
        let Some(peaks) = read(&path)? else {
            return Ok((None, None));
        };
        let limit = if let Some(had) = peaks.stopped_at {
            let Some(total) = machine() else {
                return Ok((None, None));
            };
            Some(next_service_memory(had, total))
        } else {
            None
        };
        Ok((limit, reserved(&peaks)))
    }

    pub(crate) fn service_reservation(
        &self,
        project: &str,
        service: &str,
        saved: Option<&Reading>,
    ) -> Option<u64> {
        self.reservation_at(self.service_peaks_file(project, service), saved, read)
    }

    fn reservation_at(
        &self,
        path: PathBuf,
        saved: Option<&Reading>,
        load: impl FnOnce(&Path) -> fastgate_diag::Result<Option<Peaks>>,
    ) -> Option<u64> {
        // Another generation or a kill can replace the file. Neither the receipt nor
        // the local cache may speak for a different revision.
        let revision = revision(&path)?;
        if let Some((old, bytes)) = saved
            && old == &revision
        {
            return *bytes;
        }
        if let Some((old, bytes)) = lock(&self.service_readings).get(&path)
            && old == &revision
        {
            return *bytes;
        }
        let bytes = reserved(&load(&path).ok()??);
        lock(&self.service_readings).insert(path, (revision, bytes));
        bytes
    }

    pub(crate) fn service_peak(
        &self,
        project: &str,
        service: &str,
        day: u64,
        peak: u64,
    ) -> fastgate_diag::Result<Option<Reading>> {
        let path = self.service_peaks_file(project, service);
        update_if(
            &path,
            |peaks| peaks.service.get_or_insert_default().record(day, peak),
            |peaks| Some((revision(&path)?, reserved(peaks))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(store: &Store, day: u64, mib: u64) {
        store.service_peak("p", "db", day, mib << 20).unwrap();
    }

    fn warm(store: &Store) {
        for _ in 0..10 {
            sample(store, 1, 300);
        }
    }

    fn budget(store: &Store) -> Option<u64> {
        store
            .service_budget("p", "db", || panic!("no kill to size"))
            .unwrap()
            .1
    }

    #[test]
    fn only_the_tenth_service_run_unlocks_the_smaller_charge() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        for _ in 0..9 {
            sample(&store, 1, 1);
            assert_eq!(store.service_reservation("p", "db", None), None);
        }
        sample(&store, 1, 1);
        assert_eq!(
            store.service_reservation("p", "db", None),
            Some(SERVICE_FLOOR)
        );
    }

    #[test]
    fn rust_package_runs_cannot_replace_a_full_peak_on_the_same_day() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        sample(&store, 1, 2000);
        for _ in 0..20 {
            sample(&store, 1, 80);
        }
        assert_eq!(store.service_reservation("p", "db", None), Some(2500 << 20));
    }

    #[test]
    fn a_partial_spike_lasts_for_seven_used_days_including_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        warm(&store);
        sample(&store, 3, 801);
        let charge = || store.service_reservation("p", "db", None);
        assert_eq!(charge(), Some(1002 << 20));
        for day in [4, 5, 42, 43, 44, 45] {
            sample(&store, day, 80);
            assert_eq!(charge(), Some(1002 << 20));
        }
        sample(&store, 46, 80);
        assert_eq!(charge(), Some(SERVICE_FLOOR));
    }

    #[test]
    fn a_joint_peak_after_single_checks_sizes_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        warm(&store);
        assert_eq!(store.service_reservation("p", "db", None), Some(375 << 20));
        sample(&store, 2, 1800);
        assert_eq!(budget(&store), Some(2250 << 20));
    }

    #[test]
    fn worktrees_with_different_checks_reuse_only_the_same_service_history_revision() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let writer = Store::at(dir.path()).unwrap();
        let charge = || store.service_reservation("p", "db", None);
        let unchanged = || {
            store.reservation_at(store.service_peaks_file("p", "db"), None, |_| {
                panic!("a scan read an unchanged service history twice")
            })
        };
        // The second checkout uses the same project and service even when all check names differ.
        warm(&writer);
        assert_eq!(budget(&store), Some(375 << 20));
        assert_eq!(charge(), Some(375 << 20));
        assert_eq!(unchanged(), Some(375 << 20));
        let observer = Store::at(dir.path()).unwrap();
        let path = store.service_peaks_file("p", "db");
        let saved = fastgate_base::sync::lock(&store.service_readings)[&path].clone();
        let from_receipt = || {
            observer.reservation_at(path.clone(), Some(&saved), |_| {
                panic!("an unchanged service receipt reopened the history")
            })
        };
        assert_eq!(from_receipt(), saved.1);
        sample(&writer, 2, 800);
        assert_eq!(
            observer.service_reservation("p", "db", Some(&saved)),
            Some(1000 << 20)
        );
        assert_eq!(charge(), Some(1000 << 20));
        sample(&store, 2, 80);
        assert_eq!(
            writer.service_reservation("p", "db", None),
            Some(1000 << 20)
        );
        writer
            .record_service_kill("p", "db", 3 << 30, 64 << 30)
            .unwrap();
        assert_eq!(charge(), None);
        assert_eq!(unchanged(), None);
    }

    #[test]
    fn a_kill_sets_the_high_for_seven_used_days_and_restarts_learning() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        warm(&store);
        store
            .record_service_kill("p", "db", 3 << 30, 64 << 30)
            .unwrap();
        let peaks = read(&store.service_peaks_file("p", "db")).unwrap().unwrap();
        let day = *peaks.service.unwrap().days.keys().next_back().unwrap();
        assert!(day > 1);
        let charge = || store.service_reservation("p", "db", None);
        for _ in 0..9 {
            sample(&store, day, 80);
            assert_eq!(charge(), None);
        }
        sample(&store, day, 80);
        assert_eq!(charge(), Some(3840 << 20));
        for later in 1..=6 {
            sample(&store, day + later, 80);
            assert_eq!(charge(), Some(3840 << 20));
        }
        sample(&store, day + 7, 80);
        assert_eq!(charge(), Some(SERVICE_FLOOR));
    }

    #[test]
    fn an_old_service_kill_keeps_its_limit_when_reservations_fall() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let file = store.service_peaks_file("p", "db");
        make_dir(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            serde_json::json!({"format":FORMAT,"stopped_at":3221225472u64,"runs":[]}).to_string(),
        )
        .unwrap();
        let read = || store.service_budget("p", "db", || Some(64 << 30)).unwrap();
        assert_eq!(read(), (Some(6 << 30), None));
        warm(&store);
        assert_eq!(read(), (Some(6 << 30), Some(375 << 20)));
        let saved: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        assert_eq!(saved["format"], FORMAT);
        assert_eq!(saved["runs"], serde_json::json!([]));
    }
}
