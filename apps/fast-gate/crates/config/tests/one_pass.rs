//! One load reports the faults of every file: a bad file never hides another's.

mod common;

use common::*;

#[test]
fn every_file_is_read_and_checked_whatever_another_holds() {
    let s = Setup::new(
        &[
            (
                "fast-gate.toml",
                &format!("[project]\nid = 5\ninclude = [\"parts/*.toml\"]\nbudgte = 1\n{TARGET}"),
            ),
            ("parts/a.toml", "this is not toml\n"),
            (
                "parts/b.toml",
                "[project]\nid = \"b\"\n[target.u]\nrunner = \"command\"\ncommand = [\"u\"]\nshards = 99999999999999999999\n",
            ),
            ("parts/c.toml", "[[rule]]\npaths = [\"c/**\"]\n"),
            ("fast-gate.extra.json", r#"{"defaults": {"tier": "warm"}}"#),
        ],
        &[("config.toml", "[defaults]\nbudget = \"soon\"\n")],
    );
    let err = s.load(&[], &[]).expect_err("faults in every file");
    let got: Vec<_> = err
        .iter()
        .map(|d| {
            let file = d.location.as_ref().map(|l| l.file.display().to_string());
            (d.code.id, file.unwrap_or_default())
        })
        .collect();
    for (code, file) in [
        ("FG2011", "fast-gate.toml"),       // project.id is not a string
        ("FG2003", "parts/a.toml"),         // not TOML
        ("FG2018", "parts/b.toml"),         // project in an include
        ("FG2013", "parts/b.toml"),         // a number out of range
        ("FG2015", "parts/c.toml"),         // a rule with no action
        ("FG2013", "fast-gate.extra.json"), // tier warm
    ] {
        assert!(
            got.iter().any(|(c, f)| *c == code && f.ends_with(file)),
            "no {code} in {file}: {got:#?}"
        );
    }
    assert!(
        got.iter()
            .any(|(c, f)| *c == "FG2014" && f.ends_with("config.toml")),
        "{got:#?}"
    );
    assert!(got.iter().any(|(c, _)| *c == "FG2010"), "budgte: {got:#?}");
}
