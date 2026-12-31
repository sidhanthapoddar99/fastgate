//! A kill raises the hard limit. A smaller working set only changes the reservation.
use super::*;

const WINDOW: usize = 3;

/// Even a service that was idle throughout the window can become busy between samples.
const SERVICE_FLOOR: u64 = 256 << 20;

/// The remembered hard limit and the recent reservation, from one locked writer's snapshot.
pub fn service_budget_in(
    kept: &Path,
    project: &str,
    service: &str,
    machine: impl FnOnce() -> Option<u64>,
) -> fastgate_diag::Result<(Option<u64>, Option<u64>)> {
    let path = service_peaks_path(&crate::store::kept_folder(kept, "peaks"), project, service);
    budget_at(&path, machine)
}

pub(super) fn budget_at(
    path: &Path,
    machine: impl FnOnce() -> Option<u64>,
) -> fastgate_diag::Result<(Option<u64>, Option<u64>)> {
    let Some(peaks) = read(path)? else {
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

fn reserved(peaks: &Peaks) -> Option<u64> {
    let recent = peaks.runs.iter().rev().take(WINDOW);
    let reserve = (recent.len() == WINDOW)
        .then(|| recent.map(|run| run.measured.peak).max())
        .flatten();
    reserve.map(|bytes| round_mib(with_headroom(bytes)).max(SERVICE_FLOOR))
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
        whole: bool,
    ) -> fastgate_diag::Result<()> {
        let measured = Measured {
            peak,
            at_ms: fastgate_base::time::now_ms(),
            cpu_usec: None,
            wall_ms: 0,
        };
        update_if(&self.service_peaks_file(project, service), |peaks| {
            // An incomplete workload cannot start or age the window. If its peak is
            // higher, keep it until three complete observations have displaced it.
            if !whole {
                let Some(last) = peaks.runs.last_mut().filter(|s| s.measured.peak < peak) else {
                    return false;
                };
                last.measured = measured;
                last.used = Some(peak);
                return true;
            }
            push_sample(
                peaks,
                Sample {
                    measured,
                    used: Some(peak),
                    threads: None,
                    width: None,
                    rest: Map::new(),
                },
                WINDOW,
            );
            true
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
        for _ in 0..3 {
            writer.service_peak("p", "db", 300 << 20, true).unwrap();
        }
        assert_eq!(charge(), Some(375 << 20));
        assert_eq!(unchanged(), Some(375 << 20));
        writer.service_peak("p", "db", 800 << 20, false).unwrap();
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
        let read =
            || service_budget_in(dir.path(), "p", "db", || panic!("no kill to size")).unwrap();
        assert_eq!(read(), (None, None));
        for _ in 0..3 {
            store.service_peak("p", "db", 400 << 20, true).unwrap();
        }
        assert_eq!(read(), (None, Some(500 << 20)));
    }

    #[test]
    fn service_budget_falls_only_after_three_runs_and_jumps_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let mib = 1 << 20;
        let budget = || service_budget_in(dir.path(), "p", "db", || Some(64 << 30)).unwrap();
        let ran = |n| store.service_peak("p", "db", n * mib, true).unwrap();
        assert_eq!(budget(), (None, None));
        ran(200);
        ran(240);
        assert_eq!(budget(), (None, None));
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
        assert_eq!(peaks.runs.len(), WINDOW);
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
        let budget = || service_budget_in(dir.path(), "p", "db", || Some(64 << 30)).unwrap();
        assert_eq!(budget(), (Some(6 << 30), None));
        for _ in 0..3 {
            store.service_peak("p", "db", 400 << 20, true).unwrap();
        }
        assert_eq!(budget(), (Some(6 << 30), Some(500 << 20)));
    }

    #[test]
    fn a_spike_during_learning_survives_until_three_whole_runs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let record = |peak: u64, whole| store.service_peak("p", "db", peak << 20, whole).unwrap();
        let charge = || store.service_reservation("p", "db");
        record(80, true);
        record(80, true);
        record(1600, false);
        assert_eq!(charge(), None);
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
        let record = |peak: u64, whole| store.service_peak("p", "db", peak << 20, whole).unwrap();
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
