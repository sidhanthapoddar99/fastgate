//! Values the loader refuses wherever they are written.

use crate::config::common::{Setup, TARGET};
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
fn a_rule_takes_exactly_one_action_and_the_old_owns_key_is_unknown() {
    for (text, code, key) in [
        (
            "[[rule]]\npaths = [\"a\"]\nowner = \"t\"\nignore = false\n",
            "FG2013",
            "rule[0].ignore",
        ),
        (
            "[[rule]]\npaths = [\"a\"]\nignore = false\n",
            "FG2013",
            "rule[0].ignore",
        ),
        (
            "[[rule]]\npaths = [\"a\"]\nowner = \"t\"\nignore = true\n",
            "FG2015",
            "rule[0]",
        ),
        (
            "[target.u]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"u\"]\nowns = []\n",
            "FG2010",
            "target.u.owns",
        ),
    ] {
        let s = Setup::new(&[("fastgate.toml", &format!("{text}{TARGET}"))], &[]);
        let err = s.load(&[], &[]).expect_err(text);
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(
            (err[0].code.id, loc.key.as_deref()),
            (code, Some(key)),
            "{text}"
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
