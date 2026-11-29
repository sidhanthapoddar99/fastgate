//! Values the loader refuses wherever they are written.

mod common;

use common::*;

#[test]
fn a_number_never_passes_a_string_field() {
    for budget in ["30", "9223372036854775808"] {
        let s = Setup::new(
            &[(
                "fast-gate.toml",
                &format!("[defaults]\nbudget = {budget}\n{TARGET}"),
            )],
            &[],
        );
        let err = s.load(&[], &[]).expect_err(budget);
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(loc.key.as_deref(), Some("defaults.budget"), "{budget}");
        assert!(
            ["FG2011", "FG2013"].contains(&err[0].code.id),
            "{budget}: {}",
            err[0].code.id
        );
    }
}

#[test]
fn a_rule_takes_exactly_one_action_and_owns_needs_a_glob() {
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
            "[target.u]\nrunner = \"command\"\ncommand = [\"u\"]\nowns = []\n",
            "FG2013",
            "target.u.owns",
        ),
    ] {
        let s = Setup::new(&[("fast-gate.toml", &format!("{text}{TARGET}"))], &[]);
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
            "fast-gate.toml",
            "[defaults]\ntier = \"warm\"\nbudget = \"0s\"\n",
        )],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("bad");
    let root = s.project.path().display().to_string();
    let with_root = |d: &fast_gate_diag::Diagnostic| d.notes.iter().any(|n| n.contains(&root));
    assert!(with_root(&err[0]), "{:?}", err[0].notes);
    assert_eq!(err.iter().filter(|d| with_root(d)).count(), 1);
}

#[test]
fn an_empty_command_or_owns_is_refused_in_its_own_layer_even_when_overridden() {
    let base = "[target.t]\nrunner = \"command\"\n";
    for (bad, good, key) in [
        (
            "command = [\"\"]\n",
            "{\"target\": {\"t\": {\"command\": [\"x\"]}}}",
            "target.t.command",
        ),
        (
            "command = [\"x\"]\nowns = []\n",
            "{\"target\": {\"t\": {\"owns\": [\"a/**\"]}}}",
            "target.t.owns",
        ),
    ] {
        let alone = Setup::new(&[("fast-gate.toml", &format!("{base}{bad}"))], &[]);
        let err = alone.load(&[], &[]).expect_err(bad);
        assert_eq!(err.len(), 1, "reported once: {err:?}");
        let over = Setup::new(
            &[
                ("fast-gate.toml", &format!("{base}{bad}")),
                ("fast-gate.extra.json", good),
            ],
            &[],
        );
        let err = over
            .load(&[], &[])
            .expect_err("the lower value is still wrong");
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(
            (err[0].code.id, loc.file.to_str(), loc.key.as_deref()),
            ("FG2013", Some("fast-gate.toml"), Some(key)),
            "{err:?}"
        );
        assert_eq!(err.len(), 1, "{err:?}");
    }
}
