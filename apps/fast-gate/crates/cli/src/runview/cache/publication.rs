//! An observed worker stages opaque candidates in its private, memory-backed report. The starter
//! can credit them only after the queue verifies the command's exit and the end of its whole tree.

use fast_gate_cache::{Cache, Candidate, ViewPin};
use fast_gate_diag::{Diagnostic, codes::home};
use fast_gate_home::{Home, ProjectId};
use fast_gate_queue::{Ended, Finished};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::time::SystemTime;

const PREFIX: &str = "fast-gate-cache-candidates-v1 ";
const MAX_HEADER: usize = 256 * 1024;
const WHOLE: &str = "whole";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Staged {
    project: String,
    candidates: Vec<Candidate>,
}

impl Staged {
    pub(crate) fn from_run(project: &ProjectId, candidates: Vec<Candidate>) -> Option<Self> {
        (!candidates.is_empty()).then(|| Self {
            project: project.as_str().into(),
            candidates,
        })
    }

    pub(crate) fn pack(self, stdout: &mut String) {
        let header = serde_json::to_string(&self).expect("the private cache packet serializes");
        if header.len() <= MAX_HEADER {
            stdout.insert_str(0, &format!("{PREFIX}{header}\n"));
        }
    }

    pub(crate) fn unpack(stdout: &mut String) -> Option<Self> {
        let rest = stdout.strip_prefix(PREFIX)?;
        let end = rest.find('\n')?;
        let parsed = (end <= MAX_HEADER)
            .then(|| serde_json::from_str(&rest[..end]).ok())
            .flatten();
        stdout.drain(..PREFIX.len() + end + 1);
        parsed
    }
}

pub(crate) struct Owner<'a> {
    pub home: &'a Home,
    pub project: &'a ProjectId,
    pub run_id: &'a str,
    pub units: &'a [String],
    pub full: bool,
    pub protected: Option<&'a dyn ViewPin>,
}

impl Owner<'_> {
    pub(crate) fn publish(
        &self,
        finished: &Finished,
        interrupted: bool,
        staged: Option<Staged>,
    ) -> Vec<Diagnostic> {
        let Some(view) = self.protected else {
            return Vec::new();
        };
        let Some(staged) = staged.filter(|s| {
            self.accepts(finished, interrupted, s)
                && view.recheck_grant().is_ok()
                && view.entered().recheck().is_ok()
                && s.candidates
                    .iter()
                    .all(|c| c.binds(view.entered().binding()))
        }) else {
            return Vec::new();
        };
        let warns = |why: fast_gate_cache::Unkeyable| Diagnostic::warning(&home::HOME_IO, why.0);
        let cache = match Cache::open(self.home, self.project) {
            Ok(cache) => cache,
            Err(why) => return vec![warns(why)],
        };
        let now = SystemTime::now();
        staged
            .candidates
            .into_iter()
            .filter_map(|candidate| cache.publish(candidate, now).err().map(warns))
            .collect()
    }

    fn accepts(&self, finished: &Finished, interrupted: bool, staged: &Staged) -> bool {
        let mut units = BTreeSet::new();
        self.full
            && !interrupted
            && matches!(finished.ended, Ended::Exited(exit) if exit.success())
            && finished.left == 0
            && staged.project == self.project.as_str()
            && staged.candidates.iter().all(|candidate| {
                candidate.belongs_to(self.run_id, self.units, WHOLE)
                    && units.insert(candidate.unit())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_cache::{Context, Lookup, Snapshot};
    use std::collections::{BTreeMap, BTreeSet};
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::process::ExitStatus;

    fn snapshot(root: &Path, home: &Home) -> Snapshot {
        Snapshot::take(
            root,
            &Context {
                unit: "test",
                lane: WHOLE,
                config: b"fixture",
                fast_gate_binary: [1; 32],
                toolchain: &BTreeMap::new(),
                derived: &BTreeMap::new(),
                environment: &BTreeMap::new(),
            },
            &BTreeSet::new(),
            &home.case_keys().expect("keys"),
            SystemTime::now(),
        )
        .expect("snapshot")
    }

    fn recorded(root: &Path, home: &Home, project: &ProjectId, run_id: &str) -> Staged {
        let candidate = serde_json::from_value(serde_json::json!({
            "key": snapshot(root, home).key(),
            "run_id": run_id,
            "unit": "test",
            "lane": WHOLE,
            "wall_ms": 13,
        }))
        .expect("fixture candidate packet");
        Staged::from_run(project, vec![candidate]).expect("batch")
    }

    struct Fixture {
        root: tempfile::TempDir,
        home: Home,
        project: ProjectId,
        units: Vec<String>,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().expect("temp");
            let home = Home::open(&fast_gate_home::Located {
                path: root.path().join("home"),
                source: fast_gate_home::Source::Variable,
            })
            .expect("home");
            Self {
                root,
                home,
                project: ProjectId::explicit("fixture").expect("project"),
                units: vec!["test".into()],
            }
        }

        fn owner(&self) -> Owner<'_> {
            Owner {
                home: &self.home,
                project: &self.project,
                run_id: "right-run",
                units: &self.units,
                full: true,
                protected: None,
            }
        }

        fn candidate(&self, run: &str) -> Staged {
            recorded(self.root.path(), &self.home, &self.project, run)
        }

        fn lookup(&self) -> Lookup {
            Cache::open(&self.home, &self.project).expect("store").find(
                snapshot(self.root.path(), &self.home).key(),
                SystemTime::now(),
            )
        }
    }

    fn finished(ended: Ended, left: usize) -> Finished {
        Finished {
            ended,
            wall_ms: 0,
            measured: None,
            left,
            warnings: Vec::new(),
            temp: None,
            unmeasured: None,
        }
    }

    #[test]
    fn even_a_clean_supervised_report_requires_the_protected_grant() {
        let f = Fixture::new();
        let mut stdout = "fast-gate run: the selected tests\n".to_owned();
        f.candidate("right-run").pack(&mut stdout);
        assert!(matches!(f.lookup(), Lookup::Miss(_)));
        let staged = Staged::unpack(&mut stdout).expect("capture private packet");
        assert_eq!(stdout, "fast-gate run: the selected tests\n");
        let ok = finished(Ended::Exited(ExitStatus::from_raw(0)), 0);
        assert!(f.owner().accepts(&ok, false, &staged));
        assert!(f.owner().publish(&ok, false, Some(staged)).is_empty());
        assert!(matches!(f.lookup(), Lookup::Miss(_)));
    }

    #[test]
    fn a_failed_interrupted_or_dirty_tree_and_a_wrong_run_never_publish() {
        let f = Fixture::new();
        for (finished, interrupt, run) in [
            (
                finished(Ended::Retired("memory low".into()), 0),
                false,
                "right-run",
            ),
            (
                finished(Ended::Exited(ExitStatus::from_raw(256)), 0),
                false,
                "right-run",
            ),
            (
                finished(Ended::Exited(ExitStatus::from_raw(0)), 1),
                false,
                "right-run",
            ),
            (
                finished(Ended::Exited(ExitStatus::from_raw(0)), 0),
                true,
                "right-run",
            ),
            (
                finished(Ended::Exited(ExitStatus::from_raw(0)), 0),
                false,
                "other",
            ),
        ] {
            assert!(!f.owner().accepts(&finished, interrupt, &f.candidate(run)));
        }
        assert!(matches!(f.lookup(), Lookup::Miss(_)));
    }
    #[test]
    fn repeated_certificates_and_filtered_publications_are_refused_together() {
        let f = Fixture::new();
        let ok = finished(Ended::Exited(ExitStatus::from_raw(0)), 0);
        let mut staged = f.candidate("right-run");
        staged
            .candidates
            .extend(f.candidate("right-run").candidates);
        assert!(!f.owner().accepts(&ok, false, &staged));
        let filtered = Owner {
            full: false,
            ..f.owner()
        };
        assert!(!filtered.accepts(&ok, false, &f.candidate("right-run")));
        assert!(matches!(f.lookup(), Lookup::Miss(_)));
    }
}
