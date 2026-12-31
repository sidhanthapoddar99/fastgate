//! What a filter leaves to share among the workers of one suite.

use crate::CaseId;
use crate::contract::{Filter, SuiteFiles};
use fastgate_workspace::config::{PytestShare, Run, SuiteTool};
use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::Path;
use std::time::SystemTime;

/// Read the last case names only when each worker collects the suite for itself.
/// A missing estimate leaves the usual width in force, even on a filter miss.
pub fn pieces(
    root: &Path,
    run: &Run,
    filter: &Filter,
    names: impl FnOnce() -> Option<(SystemTime, Vec<String>)>,
) -> Option<NonZeroU32> {
    if !run.kind.bounded_by_cases() {
        return None;
    }
    let suite = run.kind.suite()?;
    let files = match suite.tool {
        SuiteTool::Pytest { share, .. } => match share {
            PytestShare::Unknown => return None,
            PytestShare::Files => true,
            PytestShare::Tests => false,
        },
        SuiteTool::Jest | SuiteTool::Vitest { .. } | SuiteTool::Bun { .. } => true,
        _ => return None,
    };
    let resolved = match filter {
        Filter::Case(_) => return suite.runs_controller().then_some(NonZeroU32::MIN),
        Filter::Holds(_) => SuiteFiles::new(root, run).resolve(filter),
        Filter::Files(_) => return None,
    };
    let filter = resolved.as_ref().unwrap_or(filter);
    if files
        && let Filter::Files(selection) = filter
        && let Some(only) = selection.only()
    {
        return count(only.len());
    }
    if !suite.runs_controller() {
        // A name can occur in any file. Loading all of them still takes all the workers.
        return None;
    }
    let (started, names) = names()?;
    recorded(root, filter, files, started, names)
}

fn recorded(
    root: &Path,
    filter: &Filter,
    files: bool,
    started: SystemTime,
    names: Vec<String>,
) -> Option<NonZeroU32> {
    let chosen: Vec<_> = names
        .into_iter()
        .map(CaseId)
        .filter(|id| filter.matches(id))
        .collect();
    // Every filter text must have a recorded match; an unseen one may hold many tests.
    if chosen.is_empty() || !filter.unmatched(&chosen, CaseId::name).is_empty() {
        return None;
    }
    let mut missing = match filter {
        Filter::Files(selection) => selection.files().into_iter().collect::<BTreeSet<_>>(),
        _ => BTreeSet::new(),
    };
    let mut groups = BTreeSet::new();
    for id in &chosen {
        let file = match id.0.matches(' ').count() {
            1 => id.group()?,
            _ => id.in_files(root).last()?.0,
        };
        missing.remove(file);
        // A file edited since that pass may now hold many more tests.
        if groups.insert(file.to_owned()) && !older_than(&root.join(file), started) {
            return None;
        }
    }
    // An unseen file could keep every worker busy.
    if !missing.is_empty() {
        return None;
    }
    count(if files { groups.len() } else { chosen.len() })
}

fn older_than(path: &Path, started: SystemTime) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified < started)
}

fn count(n: usize) -> Option<NonZeroU32> {
    NonZeroU32::new(n.try_into().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, RunKind, load, test_project};
    use std::time::Duration;

    fn suite(root: &Path, flags: &str) -> Run {
        let text =
            format!("language: python\npaths: ['**']\ntest: {{ unit: {{ flags: [{flags}] }} }}\n");
        test_project::write(root, &[("boundaries/py.yaml", &text)]);
        let options = LoadOptions::files_only(Find::Upward(root.into()));
        load(&options).unwrap().config.runs["py.unit"].clone()
    }

    fn holds(text: &str) -> Filter {
        Filter::Holds(vec![text.to_owned()])
    }

    fn future() -> SystemTime {
        SystemTime::now() + Duration::from_secs(60)
    }

    #[test]
    fn a_web_suite_can_narrow_by_file_but_must_load_every_file_for_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("test_sample.py"), "").unwrap();
        std::fs::write(root.join("a.test.ts"), "").unwrap();
        let mut run = suite(root, "");
        let RunKind::Suite(suite) = &mut run.kind else {
            panic!("expected a suite")
        };
        suite.tool = SuiteTool::Vitest {
            runtime: Default::default(),
        };
        let width = |text| pieces(root, &run, &holds(text), || panic!("no history needed"));
        assert_eq!(width("name"), None);
        assert_eq!(width("a.test.ts"), NonZeroU32::new(1));
    }

    #[test]
    fn the_same_selection_can_leave_one_file_or_several_tests() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = "test_one.py";
        std::fs::write(root.join(file), "").unwrap();
        let tests = suite(root, "'-nauto'");
        let files = suite(root, "'-nauto', '--dist=loadfile'");
        let each = suite(root, "'-nauto', '--dist=each'");
        let names = || {
            Some((
                future(),
                ["test_one.py a", "test_one.py ab", "test_two.py c"]
                    .map(str::to_owned)
                    .to_vec(),
            ))
        };
        let width = |run: &Run, text| pieces(root, run, &holds(text), names);
        assert_eq!(width(&tests, file), NonZeroU32::new(2));
        assert_eq!(width(&tests, "a"), NonZeroU32::new(2));
        assert_eq!(width(&files, "a"), NonZeroU32::new(1));
        assert_eq!(width(&tests, "missing"), None);
        let cold = |run: &Run| pieces(root, run, &holds(file), || panic!("no history needed"));
        assert_eq!(cold(&files), NonZeroU32::new(1));
        assert_eq!(cold(&each), None);
        assert_eq!(pieces(root, &tests, &holds(file), || None), None);
        let case = Filter::Case(CaseId("test_one.py a".into()));
        assert_eq!(pieces(root, &tests, &case, || panic!()), NonZeroU32::new(1));
        std::fs::write(root.join("test_new.py"), "").unwrap();
        let both = Filter::Holds(vec![file.into(), "test_new.py".into()]);
        assert_eq!(pieces(root, &tests, &both, names), None);
    }

    #[test]
    fn edited_files_and_unmatched_filter_texts_never_cap_recorded_threads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("tests/api")).unwrap();
        std::fs::write(root.join("tests/api/test_a.py"), "").unwrap();
        std::fs::write(root.join("tests/api/check_b.py"), "").unwrap();
        let tests = suite(root, "'-nauto'");
        let ids = || {
            [
                "tests/api/test_a.py test_one",
                "tests/api/check_b.py test_two",
            ]
            .map(str::to_owned)
            .to_vec()
        };
        // Both files are older than the pass, and the unknown file in the folder counts too.
        let folder = holds("tests/api");
        assert_eq!(
            pieces(root, &tests, &folder, || Some((future(), ids()))),
            NonZeroU32::new(2)
        );
        // A file edited since the pass drops the cap.
        let past = SystemTime::now() - Duration::from_secs(60);
        assert_eq!(pieces(root, &tests, &folder, || Some((past, ids()))), None);
        // A second filter text with no recorded match drops the cap.
        let pair = Filter::Holds(vec!["test_one".into(), "test_new_suite".into()]);
        assert_eq!(
            pieces(root, &tests, &pair, || Some((future(), ids()))),
            None
        );
    }
}
