//! Kills raise the service limit. The last three fresh peaks of each check size its share.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Even a service that was idle throughout the window can become busy between samples.
const SERVICE_FLOOR: u64 = 256 << 20;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Check {
    /// Most recent first. A zero is an empty place, never an observation.
    recent: [u64; 3],
    /// An unfinished check can raise the charge without qualifying as a fresh result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spike: Option<(u64, usize)>,
}

impl Check {
    fn record(&mut self, peak: u64, fresh: bool) -> bool {
        let before = *self;
        if fresh {
            self.recent.rotate_right(1);
            self.recent[0] = peak;
            if let Some((raised, left)) = self.spike {
                self.spike = (left > 1 && raised > peak).then(|| (raised, left - 1));
            }
        } else if peak > self.recent[0] && self.spike.is_none_or(|(raised, _)| peak >= raised) {
            self.spike = Some((peak, self.recent.len()));
        }
        *self != before
    }

    fn highest(&self) -> u64 {
        self.recent
            .iter()
            .copied()
            .chain(self.spike.map(|s| s.0))
            .max()
            .unwrap_or(0)
    }
}

fn reserved(peaks: &Peaks) -> Option<u64> {
    if !peaks.checks.values().any(|check| check.recent[0] > 0) {
        return None;
    }
    let highest = peaks.checks.values().map(Check::highest).max()?;
    Some(round_mib(with_headroom(highest)).max(SERVICE_FLOOR))
}

/// Each measured check gets the same service-wide high-water mark. An absent
/// check still needs the full limit, but only when that check is picked.
pub fn service_budget_in(
    kept: &Path,
    project: &str,
    service: &str,
    users: &BTreeSet<String>,
    machine: impl FnOnce() -> Option<u64>,
) -> fastgate_diag::Result<(Option<u64>, BTreeMap<String, u64>)> {
    let path = service_peaks_path(&crate::store::kept_folder(kept, "peaks"), project, service);
    let Some(mut peaks) = read(&path)? else {
        return Ok(Default::default());
    };
    if peaks.checks.keys().any(|k| !users.contains(k)) {
        // Admission also reads idle services without their project configuration.
        // Prune under the writer lock so a concurrent observation survives.
        update_if(&path, |current| {
            let before = current.checks.len();
            current.checks.retain(|key, _| users.contains(key));
            let changed = current.checks.len() != before;
            peaks.checks.clone_from(&current.checks);
            peaks.stopped_at = current.stopped_at;
            changed
        })?;
    }
    let limit = if let Some(had) = peaks.stopped_at {
        let Some(total) = machine() else {
            return Ok(Default::default());
        };
        Some(next_service_memory(had, total))
    } else {
        None
    };
    let mut charges = BTreeMap::new();
    if let Some(bytes) = reserved(&peaks) {
        for (name, check) in peaks.checks {
            if check.recent[0] > 0 {
                charges.insert(name, bytes);
            }
        }
    }
    Ok((limit, charges))
}

impl Store {
    pub(crate) fn service_reservation(&self, project: &str, service: &str) -> Option<u64> {
        self.reservation_at(self.service_peaks_file(project, service), read)
    }

    fn reservation_at(
        &self,
        path: PathBuf,
        load: impl FnOnce(&Path) -> fastgate_diag::Result<Option<Peaks>>,
    ) -> Option<u64> {
        use fastgate_base::{fs::inspect::Identity, sync::lock};
        // History writers replace the file. A different writer, including a kill,
        // invalidates every reader without changing any live generation's receipt.
        let meta = std::fs::symlink_metadata(&path).ok()?;
        let revision = Identity::from_path(&path, &meta).ok()?;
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
        peak: u64,
        picked: &BTreeSet<String>,
        fresh: &BTreeSet<String>,
    ) -> fastgate_diag::Result<()> {
        update_if(&self.service_peaks_file(project, service), |peaks| {
            let mut changed = false;
            // A combined peak bounds every check that ran. If none finished
            // fresh, keep a possible spike without aging any check's readings.
            let whole = !picked.is_disjoint(fresh);
            for name in picked {
                if !whole || fresh.contains(name) {
                    let check = peaks.checks.entry(name.clone()).or_default();
                    changed |= check.record(peak, whole);
                }
            }
            changed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(checks: &[&str]) -> BTreeSet<String> {
        checks.iter().map(|s| (*s).to_owned()).collect()
    }

    fn record(store: &Store, checks: &[&str], peak: u64, fresh: &[&str]) {
        store
            .service_peak("p", "db", peak << 20, &names(checks), &names(fresh))
            .unwrap();
    }

    fn charges(dir: &Path, users: &[&str]) -> BTreeMap<String, u64> {
        service_budget_in(dir, "p", "db", &names(users), || Some(64 << 30))
            .unwrap()
            .1
    }

    #[test]
    fn twelve_checks_learn_their_shared_service_one_run_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let all = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];
        for (i, name) in all.iter().enumerate() {
            record(&store, &all, 400 + 4 * i as u64, &[name]);
            let cost = charges(dir.path(), &all);
            assert_eq!(cost.len(), i + 1);
            assert!(cost.values().all(|n| *n == (500 + 5 * i as u64) << 20));
        }
    }

    #[test]
    fn removing_a_service_user_releases_its_peak_even_while_idle() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        record(&store, &["db", "api"], 800, &["db", "api"]);
        for _ in 0..3 {
            record(&store, &["db", "api"], 80, &["api"]);
        }
        assert_eq!(charges(dir.path(), &["db", "api"])["api"], 1000 << 20);
        assert_eq!(charges(dir.path(), &["api"])["api"], SERVICE_FLOOR);
        assert_eq!(store.service_reservation("p", "db"), Some(SERVICE_FLOOR));
    }

    #[test]
    fn a_partial_spike_never_qualifies_a_cold_check() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        record(&store, &["a"], 80, &["a"]);
        record(&store, &["b"], 800, &[]);
        let cost = || charges(dir.path(), &["a", "b"]);
        assert_eq!(cost()["a"], 1000 << 20);
        assert!(!cost().contains_key("b"));
        for _ in 0..3 {
            record(&store, &["a"], 80, &["a"]);
        }
        for _ in 0..3 {
            assert_eq!(cost()["a"], 1000 << 20);
            record(&store, &["b"], 80, &["b"]);
        }
        assert_eq!(cost()["b"], SERVICE_FLOOR);
    }

    #[test]
    fn repeated_scans_reuse_only_the_same_service_history_revision() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let writer = Store::at(dir.path()).unwrap();
        let charge = || store.service_reservation("p", "db");
        let unchanged = || {
            store.reservation_at(store.service_peaks_file("p", "db"), |_| {
                panic!("a scan read an unchanged service history twice")
            })
        };
        record(&writer, &["a"], 300, &["a"]);
        assert_eq!(charge(), Some(375 << 20));
        assert_eq!(unchanged(), Some(375 << 20));
        record(&writer, &["a"], 800, &[]);
        assert_eq!(charge(), Some(1000 << 20));
        writer
            .record_service_kill("p", "db", 3 << 30, 64 << 30)
            .unwrap();
        assert_eq!(charge(), None);
        assert_eq!(unchanged(), None);
    }

    #[test]
    fn ordinary_service_history_does_not_probe_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let read = || {
            service_budget_in(dir.path(), "p", "db", &names(&["a"]), || {
                panic!("no kill to size")
            })
            .unwrap()
        };
        assert_eq!(read(), (None, BTreeMap::new()));
        record(&store, &["a"], 400, &["a"]);
        assert_eq!(read().1["a"], 500 << 20);
    }

    #[test]
    fn one_fresh_check_sets_a_budget_and_three_new_readings_displace_its_peak() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let mib = 1 << 20;
        let budget = || {
            let (limit, charges) =
                service_budget_in(dir.path(), "p", "db", &names(&["a"]), || Some(64 << 30))
                    .unwrap();
            (limit, charges.get("a").copied())
        };
        let ran = |n| record(&store, &["a"], n, &["a"]);
        assert_eq!(budget(), (None, None));
        ran(200);
        assert_eq!(budget(), (None, Some(SERVICE_FLOOR)));
        ran(240);
        assert_eq!(budget(), (None, Some(300 * mib)));
        ran(200);
        assert_eq!(budget(), (None, Some(300 * mib)));
        ran(800);
        assert_eq!(budget(), (None, Some(1000 * mib)));
        ran(200);
        ran(200);
        assert_eq!(budget(), (None, Some(1000 * mib)));
        ran(200);
        assert_eq!(budget(), (None, Some(256 * mib)));
        ran(1);
        ran(1);
        ran(1);
        assert_eq!(budget(), (None, Some(256 * mib)));
        let peaks = read(&store.service_peaks_file("p", "db")).unwrap().unwrap();
        assert_eq!(peaks.checks["a"].recent, [mib; 3]);
        store
            .record_service_kill("p", "db", 3 << 30, 64 << 30)
            .unwrap();
        assert_eq!(budget(), (Some(6 << 30), None));
    }

    #[test]
    fn an_old_service_kill_keeps_its_limit_when_reservations_fall() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let file = store.service_peaks_file("p", "db");
        make_dir(file.parent().unwrap()).unwrap();
        std::fs::write(
            file,
            serde_json::json!({"format":FORMAT,"stopped_at":3221225472u64,"runs":[]}).to_string(),
        )
        .unwrap();
        let budget = || {
            let (limit, charges) =
                service_budget_in(dir.path(), "p", "db", &names(&["a"]), || Some(64 << 30))
                    .unwrap();
            (limit, charges.get("a").copied())
        };
        assert_eq!(budget(), (Some(6 << 30), None));
        record(&store, &["a"], 400, &["a"]);
        assert_eq!(budget(), (Some(6 << 30), Some(500 << 20)));
    }

    #[test]
    fn a_spike_during_learning_survives_until_three_whole_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let record =
            |peak: u64, whole| record(&store, &["a"], peak, if whole { &["a"] } else { &[] });
        let charge = || store.service_reservation("p", "db");
        record(80, true);
        record(80, true);
        record(1600, false);
        assert_eq!(charge(), Some(2000 << 20));
        for _ in 0..2 {
            record(80, true);
            assert_eq!(charge(), Some(2000 << 20));
        }
        record(80, true);
        assert_eq!(charge(), Some(SERVICE_FLOOR));
    }

    #[test]
    fn partial_runs_raise_but_cannot_lower_a_service_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let record =
            |peak: u64, whole| record(&store, &["a"], peak, if whole { &["a"] } else { &[] });
        let charge = || store.service_reservation("p", "db");
        for _ in 0..3 {
            record(1000, true);
        }
        for _ in 0..3 {
            record(80, false);
        }
        assert_eq!(charge(), Some(1250 << 20));
        record(1600, false);
        assert_eq!(charge(), Some(2000 << 20));
        for _ in 0..2 {
            record(80, true);
        }
        assert_eq!(charge(), Some(2000 << 20));
        record(80, true);
        assert_eq!(charge(), Some(SERVICE_FLOOR));
    }
}
