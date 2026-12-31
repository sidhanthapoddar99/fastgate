//! What a filter leaves to share among the workers of one suite.

use crate::CaseId;
use crate::contract::{Filter, SuiteFiles};
use fastgate_workspace::config::{PytestShare, Run, SuiteTool};
use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::Path;

/// Read the last case names only when each worker collects the suite for itself.
/// A missing estimate leaves the usual width in force, even on a filter miss.
pub fn pieces(
    root: &Path,
    run: &Run,
    filter: &Filter,
    names: impl FnOnce() -> Vec<String>,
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
    recorded(root, filter, files, names())
}

fn recorded(root: &Path, filter: &Filter, files: bool, names: Vec<String>) -> Option<NonZeroU32> {
    let chosen = names
        .into_iter()
        .map(CaseId)
        .filter(|id| filter.matches(id));
    let mut missing = match filter {
        Filter::Files(selection) => selection.files().into_iter().collect::<BTreeSet<_>>(),
        _ if !files => return count(chosen.count()),
        _ => BTreeSet::new(),
    };
    let mut groups = BTreeSet::new();
    let mut tests = 0;
    for id in chosen {
        tests += 1;
        if !files && missing.is_empty() {
            continue;
        }
        let file = match id.0.matches(' ').count() {
            1 => id.group()?,
            _ => id.in_files(root).last()?.0,
        };
        missing.remove(file);
        if files {
            groups.insert(file.to_owned());
        }
    }
    // An unseen file could keep every worker busy.
    if !missing.is_empty() {
        return None;
    }
    count(if files { groups.len() } else { tests })
}

fn count(n: usize) -> Option<NonZeroU32> {
    NonZeroU32::new(n.try_into().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, RunKind, load, test_project};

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
            ["test_one.py a", "test_one.py ab", "test_two.py c"]
                .map(str::to_owned)
                .to_vec()
        };
        let width = |run: &Run, text| pieces(root, run, &holds(text), names);
        assert_eq!(width(&tests, file), NonZeroU32::new(2));
        assert_eq!(width(&tests, "a"), NonZeroU32::new(2));
        assert_eq!(width(&files, "a"), NonZeroU32::new(1));
        assert_eq!(width(&tests, "missing"), None);
        let cold = |run: &Run| pieces(root, run, &holds(file), || panic!("no history needed"));
        assert_eq!(cold(&files), NonZeroU32::new(1));
        assert_eq!(cold(&each), None);
        assert_eq!(pieces(root, &tests, &holds(file), Vec::new), None);
        let case = Filter::Case(CaseId("test_one.py a".into()));
        assert_eq!(pieces(root, &tests, &case, || panic!()), NonZeroU32::new(1));
        std::fs::write(root.join("test_new.py"), "").unwrap();
        let both = Filter::Holds(vec![file.into(), "test_new.py".into()]);
        assert_eq!(pieces(root, &tests, &both, names), None);
    }
}
