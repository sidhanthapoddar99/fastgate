//! Values the loader refuses wherever they are written.

use crate::config::common::*;

#[test]
fn a_number_never_passes_a_string_field() {
    for budget in ["30", "9223372036854775808"] {
        let s = Setup::new(
            &[
                ("fastgate.toml", &format!("[test]\nbudget = {budget}\n")),
                (LANE, "paths = ['**']\n"),
            ],
            &[],
        );
        let err = s.load(&[], &[]).expect_err(budget);
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(loc.key.as_deref(), Some("test.budget"), "{budget}");
        assert!(
            ["FG2011", "FG2013"].contains(&err[0].code.id),
            "{budget}: {}",
            err[0].code.id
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
    let s = Setup::new(
        &[(
            "fastgate.toml",
            "[defaults]\ntier = \"warm\"\nbudget = \"0s\"\n",
        )],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("bad");
    let root = s.project.path().display().to_string();
    let with_root = |d: &fastgate_diag::Diagnostic| d.notes.iter().any(|n| n.contains(&root));
    assert!(with_root(&err[0]), "{:?}", err[0].notes);
    assert_eq!(err.iter().filter(|d| with_root(d)).count(), 1);
}

#[test]
fn an_empty_command_or_boundary_is_refused_even_when_overridden() {
    let base = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\n";
    for (bad, good, file, key) in [
        (
            "command = [\"\"]\n",
            "{\"target\": {\"t\": {\"command\": [\"x\"]}}}",
            LANE,
            "target.t.command",
        ),
        (
            "command = [\"x\"]\n[boundary.other]\npaths = []\n",
            "{\"boundary\": {\"other\": {\"paths\": [\"a/**\"]}}}",
            ".fastgate/boundaries/other.toml",
            "boundary.other.paths",
        ),
    ] {
        let alone = Setup::new(&[("fastgate.toml", &format!("{base}{bad}"))], &[]);
        let err = alone.load(&[], &[]).expect_err(bad);
        assert_eq!(err.len(), 1, "reported once: {err:?}");
        let over = Setup::new(
            &[
                ("fastgate.toml", &format!("{base}{bad}")),
                ("fastgate.extra.json", good),
            ],
            &[],
        );
        let err = over
            .load(&[], &[])
            .expect_err("the lower value is still wrong");
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(
            (err[0].code.id, loc.file.to_str(), loc.key.as_deref()),
            (
                if key == "boundary.other.paths" {
                    "FG2047"
                } else {
                    "FG2013"
                },
                Some(file),
                Some(key)
            ),
            "{err:?}"
        );
        assert_eq!(err.len(), 1, "{err:?}");
    }
}
