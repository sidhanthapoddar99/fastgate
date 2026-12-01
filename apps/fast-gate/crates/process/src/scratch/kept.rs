//! What one sweep could not retire, told as one warning. Every run sweeps, and a warning for each
//! kept folder repeated the same lines on every run until they buried the run's own result.

use fast_gate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

/// The most reasons one warning names; the runs kept for any other reason are counted.
const NAMED: usize = 3;

/// Each reason a sweep kept a run folder, with the runs it kept for it in the order met, and every
/// kept run once, since one run can be kept for more than one reason.
#[derive(Default)]
pub(super) struct Kept {
    reasons: BTreeMap<String, Vec<String>>,
    runs: BTreeSet<String>,
}

impl Kept {
    /// `run` stays because `record` in it, or the run folder itself when `record` is `run`, could
    /// not be retired.
    pub(super) fn not_retired(&mut self, run: &Path, record: &Path, why: &io::Error) {
        let reason = if record == run {
            why.to_string()
        } else {
            let name = file_name(record);
            if name.starts_with(super::claim::PREFIX) {
                format!("its claim: {why}")
            } else {
                format!("record `{name}`: {why}")
            }
        };
        self.add(run, reason);
    }

    /// `run` has no verified fast-gate claim, so the sweep leaves it alone.
    pub(super) fn unclaimed(&mut self, run: &Path) {
        self.add(run, "no verified fast-gate claim, so it is skipped".into());
    }

    fn add(&mut self, run: &Path, reason: String) {
        let run = file_name(run);
        let runs = self.reasons.entry(reason).or_default();
        if !runs.contains(&run) {
            runs.push(run.clone());
        }
        self.runs.insert(run);
    }

    /// One warning for every run kept under `root`, the most common reason first, or `None` when
    /// the sweep kept nothing.
    pub(super) fn report(self, root: &Path) -> Option<Diagnostic> {
        let total = self.runs.len();
        if total == 0 {
            return None;
        }
        let mut groups: Vec<_> = self.reasons.into_iter().collect();
        groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
        let named: BTreeSet<&String> = groups.iter().take(NAMED).flat_map(|(_, r)| r).collect();
        let other = groups
            .iter()
            .skip(NAMED)
            .flat_map(|(_, runs)| runs)
            .filter(|run| !named.contains(run))
            .collect::<BTreeSet<_>>()
            .len();
        let mut parts: Vec<String> = groups
            .iter()
            .take(NAMED)
            .map(|(reason, runs)| match runs.len() - 1 {
                0 => format!("run `{}`: {reason}", runs[0]),
                more => format!("run `{}` and {more} more: {reason}", runs[0]),
            })
            .collect();
        if other > 0 {
            parts.push(format!("{other} more for other reasons"));
        }
        let runs = if total == 1 {
            "1 run".to_owned()
        } else {
            format!("{total} runs")
        };
        let cause = format!(
            "scratch at {} kept {runs} it could not retire: {}",
            root.display(),
            parts.join("; ")
        );
        Some(
            super::warning(&cause)
                .next("fast-gate help home-folder")
                .note("The next sweep will retry retirement."),
        )
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invalid() -> io::Error {
        io::Error::other("scratch contains an invalid scope name")
    }

    #[test]
    fn seventeen_runs_kept_for_one_reason_are_one_warning_with_a_count() {
        let root = Path::new("/run/user/1000/fastgate/scratch");
        let mut kept = Kept::default();
        for n in 0..17 {
            let run = root.join(format!("tool_{n:02}"));
            kept.not_retired(&run, &run.join("scope"), &invalid());
        }
        let warning = kept.report(root).expect("one warning");
        assert_eq!(
            warning.cause,
            "scratch at /run/user/1000/fastgate/scratch kept 17 runs it could not retire: run \
             `tool_00` and 16 more: record `scope`: scratch contains an invalid scope name"
        );
        assert_eq!(warning.code.id, "FG6024");
        assert_eq!(warning.next.as_deref(), Some("fast-gate help home-folder"));
    }

    #[test]
    fn each_reason_is_named_once_the_most_common_first_then_by_name_and_the_rest_counted() {
        let root = Path::new("/scratch");
        let mut kept = Kept::default();
        let one = root.join("one");
        kept.not_retired(&one, &root.join(".claim-one"), &io::Error::other("busy"));
        for name in ["a", "b"] {
            let run = root.join(name);
            kept.not_retired(&run, &run, &io::Error::other("gone"));
        }
        kept.unclaimed(&root.join("stray"));
        for (name, why) in [("x", "x fault"), ("y", "y fault")] {
            let run = root.join(name);
            kept.not_retired(&run, &run.join("scope"), &io::Error::other(why));
        }
        let cause = kept.report(root).expect("one warning").cause;
        assert_eq!(
            cause,
            "scratch at /scratch kept 6 runs it could not retire: run `a` and 1 more: gone; run \
             `one`: its claim: busy; run `stray`: no verified fast-gate claim, so it is skipped; 2 \
             more for other reasons"
        );
    }

    #[test]
    fn a_run_kept_for_two_records_counts_as_one_run() {
        let root = Path::new("/scratch");
        let run = root.join("one");
        let mut kept = Kept::default();
        kept.not_retired(&run, &run.join("scope"), &invalid());
        kept.not_retired(&run, &run.join("slice"), &invalid());
        let cause = kept.report(root).expect("one warning").cause;
        assert!(
            cause.starts_with("scratch at /scratch kept 1 run it could not"),
            "{cause}"
        );
    }

    #[test]
    fn a_sweep_that_kept_nothing_says_nothing() {
        assert!(Kept::default().report(Path::new("/scratch")).is_none());
    }
}
