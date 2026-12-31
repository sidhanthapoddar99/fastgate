//! Compiler demand stays separate from the queue's selection histories.
use super::{Class, KEEP, MeasuredRun, Store, push_sample, update_peaks};

const SERIES: &str = "cargo-disk-v1-";

impl Store {
    pub fn record_build_peak(
        &self,
        project: &str,
        jobs: u32,
        sample: MeasuredRun,
    ) -> fastgate_diag::Result<()> {
        let path = self.peaks_file(project, &format!("{SERIES}{jobs}"), Class::Suite);
        update_peaks(&path, |peaks| push_sample(peaks, sample.0, KEEP))
    }

    pub fn build_peak(&self, project: &str, jobs: u32) -> Option<u64> {
        let history = self
            .workload_history(project, &format!("{SERIES}{jobs}"), Class::Suite)
            .ok()?;
        if let Some(peak) = history.highest_peak() {
            return Some(peak);
        }
        // On a miss, consider only this project's file names. Recompute
        // the full name to exclude locks, other classes and other platforms.
        let mut widths = Vec::new();
        for file in history.path.parent()?.read_dir().ok()? {
            let file = file.ok()?;
            let name = file.file_name();
            let Some(width) = name
                .to_str()
                .and_then(|s| s.strip_prefix(SERIES))
                .and_then(|s| s.split_once('-'))
                .and_then(|(width, _)| width.parse::<u32>().ok())
                .filter(|&width| width != 0 && width != jobs)
            else {
                continue;
            };
            let path = self.peaks_file(project, &format!("{SERIES}{width}"), Class::Suite);
            if path.file_name() == Some(&name) {
                widths.push(width);
            }
        }
        // A wider build is the safer estimate. Above the widest known
        // build, use that one and leave the ordinary margin in place.
        widths.sort_unstable_by_key(|&n| (n < jobs, n.abs_diff(jobs)));
        widths.into_iter().find_map(|n| {
            self.workload_history(project, &format!("{SERIES}{n}"), Class::Suite)
                .ok()?
                .highest_peak()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Measured;

    #[test]
    fn prefer_the_next_wider_build_or_the_widest_measured() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        assert_eq!(store.build_peak("p", 3), None);
        for (jobs, peak) in [(2, 10), (12, 30), (5, 20), (5, 15)] {
            let sample = Measured {
                peak,
                at_ms: 1,
                cpu_usec: None,
                wall_ms: 1,
            };
            store
                .record_run("p", &format!("{SERIES}{jobs}"), Class::Suite, sample)
                .unwrap();
        }
        assert_eq!(store.build_peak("q", 5), None);
        for (jobs, peak) in [(5, 20), (1, 10), (3, 20), (6, 30), (21, 30)] {
            assert_eq!(store.build_peak("p", jobs), Some(peak), "jobs={jobs}");
        }
    }
}
