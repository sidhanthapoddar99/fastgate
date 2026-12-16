//! The extra JSON: strict, over the project files, and its rules first.

use crate::config::common::*;
use fastgate_workspace::select::Tier;
use std::path::Path;

#[test]
fn the_extra_json_overrides_values_and_its_rules_go_first() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("[[rule]]\npaths = [\"a/**\"]\nowner = \"t\"\n{TARGET}"),
            ),
            (
                "fastgate.extra.json",
                "{\n  \"rule\": [{\"paths\": [\"gen/**\"], \"ignore\": true}],\n  \"target\": {\"t\": {\"description\": \"from json\"}}\n}\n",
            ),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let rules = &l.config.model.rules;
    assert_eq!(rules[0].paths[0].glob, "gen/**");
    assert_eq!(
        rules[0].paths[0].source.file,
        Path::new("fastgate.extra.json")
    );
    assert_eq!(rules[0].paths[0].source.line, Some(2));
    assert_eq!(rules[1].paths[0].glob, "a/**");
    assert_eq!(
        l.config.model.targets["t"].description.as_deref(),
        Some("from json")
    );
}

#[test]
fn the_extra_json_is_checked_like_the_toml() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                "fastgate.extra.json",
                "{\n  \"target\": {\"t\": {\"ownz\": []}},\n  \"project\": {\"include\": []}\n}",
            ),
        ],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("bad json keys");
    assert_eq!(err[0].code.id, "FG2018");
    std::fs::write(
        s.project.path().join("fastgate.extra.json"),
        "{\n  \"target\": {\"t\": {\"ownz\": []}}\n}",
    )
    .expect("write");
    let err = s.load(&[], &[]).expect_err("unknown key");
    let loc = err[0].location.as_ref().expect("located");
    assert_eq!(err[0].code.id, "FG2010");
    assert_eq!(
        (loc.file.as_path(), loc.line, loc.key.as_deref()),
        (
            Path::new("fastgate.extra.json"),
            Some(2),
            Some("target.t.ownz")
        )
    );
}

#[test]
fn an_extra_json_that_is_not_an_object_fails_before_any_merge() {
    for (json, flags) in [
        ("[]", &[][..]),
        ("\"x\"", &[("defaults.tier", "heavy")][..]),
    ] {
        let s = Setup::new(
            &[("fastgate.toml", TARGET), ("fastgate.extra.json", json)],
            &[],
        );
        let err = s.load(&[], flags).expect_err(json);
        assert_eq!(err[0].code.id, "FG2011", "{json}");
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(loc.file, Path::new("fastgate.extra.json"));
    }
}

#[test]
fn the_extra_json_may_name_its_schema_at_the_top_only() {
    let json =
        "{\"$schema\": \"../schemas/fastgate.schema.json\", \"defaults\": {\"tier\": \"heavy\"}}";
    let s = Setup::new(
        &[("fastgate.toml", TARGET), ("fastgate.extra.json", json)],
        &[],
    );
    assert_eq!(s.load(&[], &[]).expect("loads").config.tier, Tier::Heavy);
    let nested = "{\"defaults\": {\"$schema\": \"x\"}}";
    std::fs::write(s.project.path().join("fastgate.extra.json"), nested).expect("write");
    assert_eq!(s.load(&[], &[]).expect_err("nested")[0].code.id, "FG2010");
    std::fs::write(
        s.project.path().join("fastgate.extra.json"),
        "{\"$schema\": 1}",
    )
    .expect("write");
    assert_eq!(
        s.load(&[], &[]).expect_err("not a string")[0].code.id,
        "FG2011"
    );
}

#[test]
fn a_name_keeps_the_file_that_wrote_it() {
    // The target is in the project file; the extra JSON sets its `reaches` and `covered-by`.
    let json = r#"{"target": {"t": {"reaches": ["u"], "covered-by": ["v"]}}}"#;
    // `u` and `v` exist, because the loader refuses a name that refers to nothing.
    let others = "[target.u]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                  [target.v]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n";
    let project = format!("{TARGET}\n{others}");
    let s = Setup::new(
        &[("fastgate.toml", &project), ("fastgate.extra.json", json)],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let t = &l.config.model.targets["t"];
    assert_eq!(t.source.file, Path::new("fastgate.toml"));
    for name in [&t.reaches[0], &t.covered_by[0]] {
        assert_eq!(
            name.source.file,
            Path::new("fastgate.extra.json"),
            "{}",
            name.name
        );
    }
    assert_eq!(
        t.reaches[0].source.key.as_deref(),
        Some("target.t.reaches[0]")
    );
}
