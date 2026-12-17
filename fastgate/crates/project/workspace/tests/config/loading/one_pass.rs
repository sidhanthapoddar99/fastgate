//! One load reports the faults of every file: a bad file never hides another's.

use crate::config::common::*;

#[test]
fn every_file_is_read_and_checked_whatever_another_holds() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                "[project]\nid = 5\ninclude = [\"parts/*.toml\"]\nbudgte = 1\n",
            ),
            (
                LANE,
                "paths = ['**']\n[target.u]\nrunner = \"command\"\ncommand = [\"u\"]\nshards = 99999999999999999999\n",
            ),
            ("parts/a.toml", "this is not toml\n"),
            ("parts/b.toml", "[project]\nid = \"b\"\n"),
            ("parts/c.toml", "[[rule]]\npaths = [\"c/**\"]\n"),
            ("fastgate.extra.json", r#"{"defaults": {"tier": "warm"}}"#),
        ],
        &[("fastgate.toml", "[defaults]\nbudget = \"soon\"\n")],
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
        ("FG2011", "fastgate.toml"),       // project.id is not a string
        ("FG2003", "parts/a.toml"),        // not TOML
        ("FG2018", "parts/b.toml"),        // project in an include
        ("FG2013", LANE),                  // a number out of range
        ("FG2015", "parts/c.toml"),        // a rule with no action
        ("FG2013", "fastgate.extra.json"), // tier warm
    ] {
        // A location names its file as the platform writes a path, so compare whole names.
        assert!(
            got.iter()
                .any(|(c, f)| *c == code && std::path::Path::new(f).ends_with(file)),
            "no {code} in {file}: {got:#?}"
        );
    }
    assert!(
        got.iter()
            .any(|(c, f)| *c == "FG2014" && f.ends_with("fastgate.toml")),
        "{got:#?}"
    );
    assert!(got.iter().any(|(c, _)| *c == "FG2010"), "budgte: {got:#?}");
}

/// The codes and files of a failed load, in order.
fn faults(s: &Setup) -> Vec<(&'static str, String)> {
    s.load(&[], &[])
        .expect_err("faults")
        .iter()
        .map(|d| {
            let file = d.location.as_ref().map(|l| l.file.display().to_string());
            (d.code.id, file.unwrap_or_default())
        })
        .collect()
}

#[test]
fn a_rule_fault_in_one_file_does_not_hide_another_files_rule_at_the_same_index() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!(
                    "[project]\ninclude = [\"part.toml\"]\n[[rule]]\npaths = [\"a\"]\n{TARGET}"
                ),
            ),
            ("part.toml", "rule = [1]\n"),
        ],
        &[],
    );
    let got = faults(&s);
    assert!(got.contains(&("FG2015", "fastgate.toml".into())), "{got:?}");
    assert!(got.contains(&("FG2011", "part.toml".into())), "{got:?}");
}

#[test]
fn an_out_of_range_value_is_reported_once_and_not_as_missing() {
    let s = Setup::new(
        &[
            (
                LANE,
                "paths = ['**']\n[target.t]\nrunner = 99999999999999999999\ncommand = [\"x\"]\n[target.u]\nrunner = \"command\"\n",
            ),
            ("fastgate.toml", ""),
        ],
        &[],
    );
    let got = faults(&s);
    let codes: Vec<_> = got.iter().map(|(c, _)| *c).collect();
    // t's runner is out of range, once; u's missing command is still found.
    assert_eq!(codes, ["FG2013", "FG2012"], "{got:?}");
    let err = s.load(&[], &[]).expect_err("faults");
    assert_eq!(
        err[1].location.as_ref().and_then(|l| l.key.as_deref()),
        Some("target.u.command"),
        "{err:?}"
    );
}

#[test]
fn a_broken_project_file_does_not_stop_the_extra_json_being_checked() {
    let s = Setup::new(
        &[
            ("fastgate.toml", "[target.t\n"),
            ("fastgate.extra.json", "{\"general\": {\"tier\": \"warm\"}}"),
        ],
        &[],
    );
    let got = faults(&s);
    assert_eq!(
        got,
        [
            ("FG2003", "fastgate.toml".into()),
            ("FG2013", "fastgate.extra.json".into())
        ],
        "{got:?}"
    );
}

#[test]
fn a_bad_schema_line_keeps_the_rest_of_its_part() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                "fastgate.extra.json",
                "{\"$schema\": 1, \"general\": {\"tier\": \"warm\"}}",
            ),
        ],
        &[],
    );
    let got = faults(&s);
    assert_eq!(
        got,
        [
            ("FG2011", "fastgate.extra.json".into()),
            ("FG2013", "fastgate.extra.json".into())
        ],
        "{got:?}"
    );
    let err = s.load(&[], &[]).expect_err("faults");
    let keys: Vec<_> = err
        .iter()
        .map(|d| d.location.as_ref().and_then(|l| l.key.clone()))
        .collect();
    assert_eq!(
        keys,
        [Some("$schema".into()), Some("general.tier".into())],
        "{err:?}"
    );
}
