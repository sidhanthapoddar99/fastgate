//! Values the loader refuses wherever they are written.

use crate::config::form::{MAIN, Project};

const API: &str = ".fastgate/boundaries/api.yaml";

#[test]
fn a_number_is_no_duration() {
    for limit in ["30", "9223372036854775808"] {
        let checks = format!("checks:\n  case-limit: {limit}\n");
        let faults = Project::new(&[(MAIN, &checks), (API, "paths: ['**']\n")]).faults();
        let place = format!("{MAIN}:2: `checks.case-limit`: `{limit}` is not a duration: ");
        assert!(
            faults.len() == 1 && faults[0].starts_with(&place),
            "{limit}: {faults:?}"
        );
    }
}

#[test]
fn a_failed_load_names_the_project_root_once() {
    let project = Project::new(&[(MAIN, "checks: { case-limit: 0s, parallel: maybe }\n")]);
    let err = project.load().expect_err("bad");
    assert_eq!(err.len(), 2, "{err:?}");
    let root = project.root.path().display().to_string();
    let with_root = |d: &fastgate_diag::Diagnostic| d.notes.iter().any(|n| n.contains(&root));
    assert!(with_root(&err[0]), "{:?}", err[0].notes);
    assert_eq!(err.iter().filter(|d| with_root(d)).count(), 1);
}

#[test]
fn an_empty_command_or_boundary_is_refused_where_it_stands() {
    let command =
        |run: &str| format!("paths: ['**']\ncustom:\n  unit:\n    type: test\n    run: {run}\n");
    for (text, line, says) in [
        ("paths: []\n".to_owned(), 1, "`api.paths`"),
        (command("[]"), 5, "the command is empty"),
        (command("['']"), 5, "the command is empty"),
    ] {
        let faults = Project::new(&[(API, &text)]).faults();
        let place = format!("{API}:{line}: ");
        assert!(
            faults.len() == 1 && faults[0].starts_with(&place) && faults[0].contains(says),
            "{text}: {faults:?}"
        );
    }
}
