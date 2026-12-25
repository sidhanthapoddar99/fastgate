//! Whose a file is, and which files count for a check.

mod names;
mod scopes;

use crate::config::{Find, LoadOptions, Loaded, RunKind, load, test_project};
use std::time::Duration;

/// A project with these files as its config.
pub(super) fn project(files: &[(&str, &str)]) -> Result<Loaded, Vec<fastgate_diag::Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    test_project::write(dir.path(), files);
    load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
}

/// Lines of a boundary file with one command, `<boundary>.t`.
const T: &str = "custom:\n  t: { type: test, run: [look], reads: [] }\n";

/// A project with only the boundary `one` of these `paths`.
fn one(paths: &str) -> Loaded {
    project(&[("boundaries/one.yaml", &format!("paths: [{paths}]\n{T}"))]).unwrap()
}

/// `front` uses `ui`, which uses `shared`, and `second` has files of `ui` too. `.fastignore` leaves
/// out each `.tmp` and takes back a document, one `.tmp` and a folder of a build.
fn overlapping(more: &[(&str, &str)]) -> Loaded {
    let front = format!("paths: [apps/web/**, apps/admin/**]\nuses: [ui, shared]\n{T}");
    let second = format!("paths: ['ui/**', 'ui/lib/**', '!ui/tmp/**']\n{T}");
    let mut files = vec![
        ("boundaries/shared.yaml", "paths: [lib/**]\n"),
        ("boundaries/ui.yaml", "paths: [ui/**]\nuses: [shared]\n"),
        ("boundaries/front.yaml", front.as_str()),
        ("boundaries/second.yaml", second.as_str()),
        (
            ".fastignore",
            "*.tmp\n!/ui/docs/required.md\n!/ui/special.tmp\n!/ui/dist/data/**\n",
        ),
    ];
    files.extend(more);
    project(&files).unwrap()
}

#[test]
fn a_group_has_the_values_of_its_boundary_and_its_own_ones_win() {
    let api = "\
language: go
paths: [apps/api/**]
parallel: false
case-limit: 15s
env: { LEFT: shared, RIGHT: shared }
test:
  unit: { env: { RIGHT: local } }
  own: { case-limit: 20s, parallel: true }
";
    let loaded = project(&[
        ("fastgate.yaml", "checks: { case-limit: 10s }\n"),
        ("boundaries/api.yaml", api),
        ("boundaries/far.yaml", "language: go\npaths: [far/**]\n"),
    ])
    .unwrap();
    let run = |name: &str| &loaded.config.runs[name];
    let parallel = |name: &str| match &run(name).kind {
        RunKind::Go(go) => go.parallel,
        other => panic!("expected Go: {other:?}"),
    };
    for (name, seconds, beside) in [
        ("api.unit", 15, false),
        ("api.own", 20, true),
        ("far.unit", 10, true),
    ] {
        let budget = Some(Duration::from_secs(seconds));
        assert_eq!(run(name).budget, budget, "{name}");
        assert_eq!(parallel(name), beside, "{name}");
    }
    assert_eq!(run("api.unit").env["LEFT"], "shared");
    assert_eq!(run("api.unit").env["RIGHT"], "local");
    let report = loaded.target_settings_report("api.unit").unwrap();
    let place = &report.sources["parallel"];
    assert_eq!((&place.value, place.line), (&false.into(), Some(3)));
}

#[test]
fn a_boundary_owns_each_path_once_and_uses_other_boundaries_transitively() {
    let loaded = overlapping(&[]);
    let file = &loaded.project;
    let mut paths = super::paths(file, "front.t");
    paths.sort();
    assert_eq!(paths, ["apps/admin/**", "apps/web/**", "lib/**", "ui/**"]);
    let owners = super::Owners::new(file).unwrap();
    assert_eq!(owners.owners("lib/main.ts"), ["shared"]);
    assert!(owners.owners("misc/other.ts").is_empty());
    assert_eq!(owners.owners_of_dir("apps/web"), ["front"]);
}

#[test]
fn a_boundary_needs_paths_that_are_globs_of_the_project() {
    for paths in ["paths: []\n", "paths: ['../x']\n", "paths: ['x/[']\n"] {
        let loaded = project(&[("boundaries/x.yaml", paths)]);
        assert!(loaded.is_err(), "{paths}");
    }
}

#[test]
fn boundary_warning_switches_are_independent_and_default_to_on() {
    let warnings = |main: &str| {
        let files = [
            ("fastgate.yaml", main),
            ("boundaries/a.yaml", "paths: [a/**]\n"),
        ];
        project(&files).unwrap().project.warnings
    };
    let defaults = warnings("");
    assert!(defaults.project_dir_check && defaults.other_boundary);
    assert!(defaults.outside_boundaries && defaults.unowned_code);
    assert!(defaults.tracked_ignored && defaults.force_include && defaults.ignored_read);
    let quiet = warnings("quiet: [project-dir-check, unowned-code]\n");
    assert!(!quiet.project_dir_check && !quiet.unowned_code);
    assert!(quiet.outside_boundaries && quiet.other_boundary);
}
