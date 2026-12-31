//! A kill raises the hard limit. A smaller working set only changes the reservation.
use super::*;

const WINDOW: usize = 3;

/// Even a service that was idle throughout the window can become busy between samples.
pub(crate) const SERVICE_FLOOR: u64 = 256 << 20;

/// The remembered hard limit and the recent reservation, from one locked writer's snapshot.
pub fn service_budget_in(
    kept: &Path,
    project: &str,
    service: &str,
    machine: u64,
) -> fastgate_diag::Result<(Option<u64>, Option<u64>)> {
    let path = service_peaks_path(&crate::store::kept_folder(kept, "peaks"), project, service);
    budget_at(&path, machine)
}

pub(super) fn budget_at(
    path: &Path,
    machine: u64,
) -> fastgate_diag::Result<(Option<u64>, Option<u64>)> {
    let Some(peaks) = read(path)? else {
        return Ok((None, None));
    };
    let limit = peaks
        .stopped_at
        .map(|had| next_service_memory(had, machine));
    let recent = peaks.runs.iter().rev().take(WINDOW);
    let reserve = (recent.len() == WINDOW)
        .then(|| recent.map(|run| run.measured.peak).max())
        .flatten();
    Ok((
        limit,
        reserve.map(|bytes| round_mib(with_headroom(bytes)).max(SERVICE_FLOOR)),
    ))
}

impl Store {
    pub(crate) fn service_peak(
        &self,
        project: &str,
        service: &str,
        peak: u64,
    ) -> fastgate_diag::Result<()> {
        let measured = Measured {
            peak,
            at_ms: fastgate_base::time::now_ms(),
            cpu_usec: None,
            wall_ms: 0,
        };
        update_peaks(&self.service_peaks_file(project, service), |peaks| {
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
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_budget_falls_only_after_three_runs_and_jumps_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let mib = 1 << 20;
        let budget = || service_budget_in(dir.path(), "p", "db", 64 << 30).unwrap();
        let ran = |n| store.service_peak("p", "db", n * mib).unwrap();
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
        let budget = || service_budget_in(dir.path(), "p", "db", 64 << 30).unwrap();
        assert_eq!(budget(), (Some(6 << 30), None));
        for _ in 0..3 {
            store.service_peak("p", "db", 400 << 20).unwrap();
        }
        assert_eq!(budget(), (Some(6 << 30), Some(500 << 20)));
    }
}
