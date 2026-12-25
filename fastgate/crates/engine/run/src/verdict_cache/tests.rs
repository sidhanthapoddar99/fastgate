//! A verdict decision parses the config again only when a file the load consulted changed, and it
//! still refuses every change a fresh load would see: a language's file, a new local file, a new
//! boundary and a changed variable. The checkout, run and report that the other verdict tests share
//! are here too.

use super::permit::reads_external;
use super::{Run, Scope, check::Checks, config_unchanged};
use crate::language::Languages;
use crate::session::{Report, TargetReport};
use crate::verdict::{CaseStatus, Judged, TargetStatus};
use crate::{CaseId, CaseResult, Reported};
use fastgate_base::{fs::claimed::Claimed, test_git::git};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{
    Find, LoadOptions, Loaded, OPTIONS, Run as TargetConfig, load, test_project,
};
use fastgate_workspace::git::Repo;
use std::{cell::Cell, collections::BTreeMap, fs, path::Path};

thread_local! {
    /// How many times this thread parsed the config again to compare it.
    pub(super) static RELOADS: Cell<usize> = const { Cell::new(0) };
}

const FILE: &str = ".fastgate/boundaries/suite.yaml";
const BOUNDARY: &str = "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n";
const RUST: &str = ".fastgate/languages/rust.yaml";

/// Only verdict fixtures need a real commit. Pure config comparisons use a directory marker.
pub(super) fn committed_checkout(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["add", "--", "."]);
    git(root, &["commit", "-qm", "fixture"]);
}

/// What a run that narrows no target narrows.
pub(super) static NONE: BTreeMap<String, TargetConfig> = BTreeMap::new();

/// What a run over the checkout of `loaded` is given when it narrows no target.
pub(super) fn scope<'a>(
    loaded: &'a Loaded,
    (home, project): (&'a Home, &'a ProjectId),
    dir: &'a Claimed,
    languages: &'a Languages<'a>,
) -> Scope<'a> {
    Scope {
        loaded,
        scoped: &NONE,
        filters: super::Filters::default(),
        home,
        project,
        run_id: "test-run",
        dir,
        languages,
        shadow: false,
        repo: Repo::open(&loaded.root).unwrap(),
    }
}

/// A run that draws no pass for a check by chance, so a test knows which targets are reused.
pub(super) fn drawn_run(scope: Scope<'_>) -> Run<'_> {
    let options = scope.loaded.options.clone();
    let reload = Box::new(move || Some(options.clone()));
    let mut run = Run::new(scope, reload).expect("verdict cache run");
    run.checks = Checks::Drawn;
    run
}

/// The report of a run in which each target of `names` passed its one case.
pub(super) fn passing_report(names: &[impl AsRef<str>]) -> Report {
    let target = |name: &str| {
        let mut result = CaseResult::new(CaseId(format!("{name}::ok")), Reported::Passed, None);
        result.retries = Some(0);
        TargetReport {
            cases: vec![Judged {
                case_key: None,
                result,
                status: CaseStatus::Passed,
                why: None,
            }],
            ..TargetReport::unmeasured(
                name,
                TargetStatus::Passed,
                format!("{name}.log").into(),
                "fixture",
            )
        }
    };
    Report {
        no_work: None,
        targets: names.iter().map(|name| target(name.as_ref())).collect(),
        filter: None,
        steps: Vec::new(),
        width: 1,
        queue: "none".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
        prepared: None,
    }
}

struct Project {
    dir: tempfile::TempDir,
    options: LoadOptions,
    loaded: Loaded,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // A `.git` folder bounds the walk up to the project file.
        fs::create_dir(dir.path().join(".git")).unwrap();
        test_project::write(
            dir.path(),
            &[
                ("boundaries/suite.yaml", BOUNDARY),
                ("languages/rust.yaml", "share-builds: false\n"),
            ],
        );
        let options = LoadOptions::files_only(Find::Upward(dir.path().to_owned()));
        let loaded = load(&options).unwrap();
        Self {
            dir,
            options,
            loaded,
        }
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Whether the config still matches, and whether it was parsed again to tell.
    fn check(&self, options: &LoadOptions) -> (bool, bool) {
        let before = RELOADS.with(Cell::get);
        let same = config_unchanged(&self.loaded, options);
        (same, RELOADS.with(Cell::get) > before)
    }
}

#[test]
fn an_unchanged_config_is_not_parsed_again() {
    let project = Project::new();
    for _ in 0..3 {
        assert_eq!(project.check(&project.options), (true, false));
    }
}

#[test]
fn an_edit_that_changes_nothing_still_matches_after_a_fresh_load() {
    let project = Project::new();
    project.write(FILE, &format!("{BOUNDARY}# a note\n"));
    assert_eq!(project.check(&project.options), (true, true));
}

#[test]
fn an_edited_language_or_boundary_does_not_match() {
    for (file, text) in [
        (RUST, "share-builds: true\n".into()),
        (FILE, BOUNDARY.replace("true", "false")),
        (".fastignore", "*.tmp\n".into()),
    ] {
        let project = Project::new();
        project.write(file, &text);
        assert_eq!(project.check(&project.options), (false, true), "{file}");
    }
}

#[test]
fn a_new_local_file_does_not_match() {
    let project = Project::new();
    project.write(
        ".fastgate/local/boundaries/suite.yaml",
        "custom:\n  t: { run: ['false'] }\n",
    );
    assert_eq!(project.check(&project.options), (false, true));
}

#[test]
fn a_new_language_or_boundary_does_not_match() {
    for (file, text) in [
        (
            ".fastgate/languages/python.yaml",
            "mypy-incremental: true\n",
        ),
        (".fastgate/boundaries/more.yaml", "paths: ['more/**']\n"),
    ] {
        let project = Project::new();
        project.write(file, text);
        assert_eq!(project.check(&project.options), (false, true), "{file}");
    }
}

#[test]
fn a_changed_variable_does_not_match() {
    let project = Project::new();
    let mut options = project.options.clone();
    options.env.insert(OPTIONS[1].env.into(), "77s".into());
    assert_eq!(project.check(&options), (false, true));
}

#[test]
fn a_checkout_boundary_that_appears_below_the_project_does_not_match() {
    let project = Project::new();
    let sub = project.dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    let options = LoadOptions::files_only(Find::Upward(sub.clone()));
    let loaded = load(&options).unwrap();
    assert!(config_unchanged(&loaded, &options));
    // A nested checkout ends the walk at `sub`, so a fresh load finds no project file.
    fs::create_dir(sub.join(".git")).unwrap();
    let before = RELOADS.with(Cell::get);
    assert!(!config_unchanged(&loaded, &options));
    assert!(RELOADS.with(Cell::get) > before);
}

#[test]
fn an_external_tree_of_a_parts_target_stops_reuse_for_its_parts() {
    let dir = tempfile::tempdir().unwrap();
    for folder in [".git", "models"] {
        fs::create_dir(dir.path().join(folder)).unwrap();
    }
    let rust = |name| {
        format!(
            "[target.{name}]\nboundary = 'suite'\nrunner = \"rust\"\npackages = [\"{name}\"]\nselection = \"opt-in\"\n"
        )
    };
    let text = format!(
        "[boundary.suite]\npaths = ['**']\n{}{}[target.all]\nboundary = 'suite'\nrunner = \"parts\"\nparts = [\"a\"]\n\
         [external.m]\nroot = \"models\"\ntargets = [\"all\"]\n",
        rust("a"),
        rust("b")
    );
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        &text,
    )
    .unwrap();
    let options = LoadOptions::files_only(Find::Upward(dir.path().to_owned()));
    let config = load(&options).unwrap().config;
    assert!(reads_external(&config, "a"));
    assert!(!reads_external(&config, "b"));
}
