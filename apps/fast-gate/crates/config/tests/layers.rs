//! The layers of a config: includes, the extra JSON, the global config, variables and flags, and
//! which one wins.

use fast_gate_config::{Find, FlagValue, LayerKind, LoadOptions, Loaded, Source, load};
use fast_gate_diag::{Diagnostic, Severity};
use fast_gate_select::{RuleAction, Tier};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const TARGET: &str = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
}

/// A project and a home folder, each with these files.
struct Setup {
    project: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Setup {
    fn new(project: &[(&str, &str)], home: &[(&str, &str)]) -> Self {
        let s = Self {
            project: tempfile::tempdir().expect("temp"),
            home: tempfile::tempdir().expect("temp"),
        };
        write(s.project.path(), project);
        write(s.home.path(), home);
        s
    }

    fn options(&self, env: &[(&str, &str)], flags: &[(&str, &str)]) -> LoadOptions {
        LoadOptions {
            find: Find::Upward(self.project.path().into()),
            home: Some(self.home.path().into()),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            flags: flags
                .iter()
                .map(|(k, v)| FlagValue {
                    key: (*k).to_owned(),
                    value: (*v).to_owned(),
                })
                .collect(),
        }
    }

    fn load(
        &self,
        env: &[(&str, &str)],
        flags: &[(&str, &str)],
    ) -> Result<Loaded, Vec<Diagnostic>> {
        load(&self.options(env, flags))
    }
}

fn budget_source(l: &Loaded) -> String {
    l.tree
        .at(&["defaults", "budget"])
        .map_or_else(|| Source::Default.to_string(), |n| n.source.to_string())
}

/// Loads and checks the budget in force and where it came from.
fn assert_budget(s: &Setup, env: &[(&str, &str)], flags: &[(&str, &str)], secs: u64, source: &str) {
    let l = s.load(env, flags).expect("loads");
    assert_eq!(l.config.budget, Duration::from_secs(secs), "from {source}");
    let got = budget_source(&l);
    assert!(got.ends_with(source), "{got} is not {source}");
}

#[test]
fn each_layer_wins_over_the_one_below() {
    let project = format!("[defaults]\nbudget = \"2s\"\n{TARGET}");
    let s = Setup::new(
        &[
            ("fast-gate.toml", &project),
            (
                "fast-gate.extra.json",
                "{\"defaults\": {\"budget\": \"3s\"}}",
            ),
        ],
        &[("config.toml", "[defaults]\nbudget = \"1s\"\n")],
    );
    let env = [("FASTGATE_BUDGET", "4s")];
    assert_budget(&s, &env, &[("defaults.budget", "5s")], 5, "flag --budget");
    assert_budget(&s, &env, &[], 4, "env FASTGATE_BUDGET");
    assert_budget(&s, &[], &[], 3, "fast-gate.extra.json:1:25");
    std::fs::remove_file(s.project.path().join("fast-gate.extra.json")).expect("rm");
    assert_budget(&s, &[], &[], 2, "fast-gate.toml:2:10");
    std::fs::write(s.project.path().join("fast-gate.toml"), TARGET).expect("write");
    assert_budget(&s, &[], &[], 1, "config.toml:2:10");
    std::fs::remove_file(s.home.path().join("config.toml")).expect("rm");
    assert_budget(&s, &[], &[], 30, "built-in default");
    let kinds: Vec<_> = s
        .load(&[], &[])
        .expect("loads")
        .layers
        .into_iter()
        .map(|l| l.kind)
        .collect();
    assert_eq!(kinds, [LayerKind::Project]);
}

#[test]
fn a_global_value_no_layer_overrides_stands_with_its_source() {
    let s = Setup::new(
        &[("fast-gate.toml", TARGET)],
        &[("config.toml", "[defaults]\ntier = \"heavy\"\n")],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(l.config.tier, Tier::Heavy);
    let tier = l.tree.at(&["defaults", "tier"]).expect("tier");
    assert!(
        tier.source.to_string().ends_with("config.toml:2:8"),
        "{}",
        tier.source
    );
}

#[test]
fn a_bad_value_from_a_variable_names_the_variable() {
    let s = Setup::new(&[("fast-gate.toml", TARGET)], &[]);
    let err = s
        .load(&[("FASTGATE_TIER", "warm")], &[])
        .expect_err("bad tier");
    assert_eq!(err[0].code.id, "FG2013");
    assert!(
        err[0].cause.contains("env FASTGATE_TIER"),
        "{}",
        err[0].cause
    );
    assert!(err[0].location.is_none());
}

#[test]
fn includes_merge_in_path_order_and_their_rules_follow_the_project_files() {
    let s = Setup::new(
        &[
            (
                "fast-gate.toml",
                &format!(
                    "[project]\ninclude = [\"fast-gate.d/*.toml\"]\n[[rule]]\npaths = [\"main/**\"]\nowner = \"t\"\n{TARGET}"
                ),
            ),
            (
                "fast-gate.d/b.toml",
                "[[rule]]\npaths = [\"b/**\"]\nignore = true\n",
            ),
            (
                "fast-gate.d/a.toml",
                "[[rule]]\npaths = [\"a/**\"]\nowner = \"u\"\n[target.u]\nrunner = \"command\"\ncommand = [\"u\"]\n",
            ),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let globs: Vec<_> = l
        .config
        .model
        .rules
        .iter()
        .map(|r| r.paths[0].glob.as_str())
        .collect();
    assert_eq!(globs, ["main/**", "a/**", "b/**"]);
    let a = &l.config.model.rules[1];
    assert_eq!(a.source.file, Path::new("fast-gate.d/a.toml"));
    // A rule's key is its place in its own file, not in the joined list.
    assert_eq!(a.source.key.as_deref(), Some("rule[0]"));
    assert_eq!(
        l.config.model.targets["u"].source.file,
        Path::new("fast-gate.d/a.toml")
    );
    assert_eq!(l.config.model.rules[2].action, RuleAction::Ignore);
}

#[test]
fn a_key_in_two_project_files_and_project_in_an_include_are_errors() {
    let s = Setup::new(
        &[
            (
                "fast-gate.toml",
                &format!(
                    "[project]\ninclude = [\"more.toml\"]\n[defaults]\ntier = \"fast\"\n{TARGET}"
                ),
            ),
            (
                "more.toml",
                "[project]\nid = \"x\"\n[defaults]\ntier = \"heavy\"\n",
            ),
        ],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("two faults");
    let got: Vec<_> = err
        .iter()
        .map(|d| {
            (
                d.code.id,
                d.location.as_ref().map(|l| (l.file.clone(), l.line)),
            )
        })
        .collect();
    assert_eq!(
        got,
        [("FG2018", Some(("more.toml".into(), Some(1))))],
        "the include fault stops the load before the merge"
    );
    std::fs::write(
        s.project.path().join("more.toml"),
        "[defaults]\ntier = \"heavy\"\n",
    )
    .expect("write");
    let err = s.load(&[], &[]).expect_err("set twice");
    assert_eq!(err[0].code.id, "FG2019");
    let loc = err[0].location.as_ref().expect("located");
    assert_eq!(
        (loc.file.as_path(), loc.line),
        (Path::new("more.toml"), Some(2))
    );
    assert_eq!(err[0].notes, ["first set at fast-gate.toml:4:8"]);
}

#[test]
fn include_globs_are_checked() {
    for (glob, code) in [
        ("../outside.toml", "FG2017"),
        ("/etc/x.toml", "FG2017"),
        ("missing.toml", "FG2017"),
        ("*.toml", "FG2017"),
        ("[", "FG2017"),
    ] {
        let s = Setup::new(
            &[(
                "fast-gate.toml",
                &format!("[project]\ninclude = [{glob:?}]\n{TARGET}"),
            )],
            &[],
        );
        let err = s.load(&[], &[]).expect_err(glob);
        assert_eq!(err[0].code.id, code, "{glob}");
        assert_eq!(
            err[0].location.as_ref().and_then(|l| l.line),
            Some(2),
            "{glob}"
        );
    }
    let s = Setup::new(
        &[(
            "fast-gate.toml",
            &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
        )],
        &[],
    );
    let l = s.load(&[], &[]).expect("an empty glob only warns");
    assert_eq!(l.warnings.len(), 1);
    assert_eq!(
        (l.warnings[0].code.id, l.warnings[0].severity),
        ("FG2021", Severity::Warning)
    );
}

#[test]
fn the_extra_json_overrides_values_and_its_rules_go_first() {
    let s = Setup::new(
        &[
            (
                "fast-gate.toml",
                &format!("[[rule]]\npaths = [\"a/**\"]\nowner = \"t\"\n{TARGET}"),
            ),
            (
                "fast-gate.extra.json",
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
        Path::new("fast-gate.extra.json")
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
            ("fast-gate.toml", TARGET),
            (
                "fast-gate.extra.json",
                "{\n  \"target\": {\"t\": {\"ownz\": []}},\n  \"project\": {\"include\": []}\n}",
            ),
        ],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("bad json keys");
    assert_eq!(err[0].code.id, "FG2018");
    std::fs::write(
        s.project.path().join("fast-gate.extra.json"),
        "{\n  \"target\": {\"t\": {\"ownz\": []}}\n}",
    )
    .expect("write");
    let err = s.load(&[], &[]).expect_err("unknown key");
    let loc = err[0].location.as_ref().expect("located");
    assert_eq!(err[0].code.id, "FG2010");
    assert_eq!(
        (loc.file.as_path(), loc.line, loc.key.as_deref()),
        (
            Path::new("fast-gate.extra.json"),
            Some(2),
            Some("target.t.ownz")
        )
    );
}

#[test]
fn the_global_config_takes_only_its_own_sections() {
    let s = Setup::new(
        &[("fast-gate.toml", TARGET)],
        &[("config.toml", "[cache]\nmax-size = \"10G\"\n")],
    );
    let err = s.load(&[], &[]).expect_err("unknown section");
    assert_eq!(err[0].code.id, "FG2010");
    assert_eq!(
        err[0].location.as_ref().and_then(|l| l.key.as_deref()),
        Some("cache")
    );
    assert!(
        err[0]
            .location
            .as_ref()
            .is_some_and(|l| l.file.is_absolute())
    );
}

#[test]
fn an_extra_json_that_is_not_an_object_fails_before_any_merge() {
    for (json, flags) in [
        ("[]", &[][..]),
        ("\"x\"", &[("defaults.tier", "heavy")][..]),
    ] {
        let s = Setup::new(
            &[("fast-gate.toml", TARGET), ("fast-gate.extra.json", json)],
            &[],
        );
        let err = s.load(&[], flags).expect_err(json);
        assert_eq!(err[0].code.id, "FG2011", "{json}");
        let loc = err[0].location.as_ref().expect("located");
        assert_eq!(loc.file, Path::new("fast-gate.extra.json"));
    }
}

#[test]
fn the_extra_json_may_name_its_schema_at_the_top_only() {
    let json =
        "{\"$schema\": \"../schemas/fast-gate.schema.json\", \"defaults\": {\"tier\": \"heavy\"}}";
    let s = Setup::new(
        &[("fast-gate.toml", TARGET), ("fast-gate.extra.json", json)],
        &[],
    );
    assert_eq!(s.load(&[], &[]).expect("loads").config.tier, Tier::Heavy);
    let nested = "{\"defaults\": {\"$schema\": \"x\"}}";
    std::fs::write(s.project.path().join("fast-gate.extra.json"), nested).expect("write");
    assert_eq!(s.load(&[], &[]).expect_err("nested")[0].code.id, "FG2010");
    std::fs::write(
        s.project.path().join("fast-gate.extra.json"),
        "{\"$schema\": 1}",
    )
    .expect("write");
    assert_eq!(
        s.load(&[], &[]).expect_err("not a string")[0].code.id,
        "FG2011"
    );
}

#[cfg(unix)]
#[test]
fn an_include_may_not_reach_outside_the_root_through_a_link() {
    let outside = tempfile::tempdir().expect("temp");
    std::fs::write(
        outside.path().join("evil.toml"),
        "[defaults]\ntier = \"heavy\"\n",
    )
    .expect("write");
    let s = Setup::new(
        &[(
            "fast-gate.toml",
            &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
        )],
        &[],
    );
    let parts = s.project.path().join("parts");
    std::fs::create_dir(&parts).expect("mkdir");
    std::os::unix::fs::symlink(outside.path().join("evil.toml"), parts.join("a.toml"))
        .expect("link");
    let err = s.load(&[], &[]).expect_err("outside");
    assert_eq!(err[0].code.id, "FG2017");
    assert!(
        err[0].cause.contains("outside the project root"),
        "{}",
        err[0].cause
    );

    // A link back to the project file is the project file, not a second part.
    std::fs::remove_file(parts.join("a.toml")).expect("rm");
    std::os::unix::fs::symlink(
        s.project.path().join("fast-gate.toml"),
        parts.join("a.toml"),
    )
    .expect("link");
    let err = s.load(&[], &[]).expect_err("itself");
    assert!(
        err[0].cause.contains("the project file itself"),
        "{}",
        err[0].cause
    );

    // Two paths to one part merge it once: the first in path order stays.
    std::fs::remove_file(parts.join("a.toml")).expect("rm");
    std::fs::write(parts.join("b.toml"), "[defaults]\ntier = \"heavy\"\n").expect("write");
    std::os::unix::fs::symlink(parts.join("b.toml"), parts.join("a.toml")).expect("link");
    let l = s.load(&[], &[]).expect("one part, once");
    assert_eq!(l.config.tier, Tier::Heavy);
    assert_eq!(
        l.layers
            .iter()
            .filter(|x| x.kind == LayerKind::Include)
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_include_folder_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let s = Setup::new(
        &[
            (
                "fast-gate.toml",
                &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
            ),
            ("parts/a.toml", "[defaults]\ntier = \"heavy\"\n"),
        ],
        &[],
    );
    let parts = s.project.path().join("parts");
    std::fs::set_permissions(&parts, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let readable = std::fs::read_dir(&parts).is_ok();
    let result = s.load(&[], &[]);
    std::fs::set_permissions(&parts, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    if readable {
        return; // Running as root: permissions do not stop reading, so there is nothing to test.
    }
    let err = result.expect_err("unreadable");
    assert_eq!(err[0].code.id, "FG2017");
    assert!(
        err[0].cause.contains("could not be read"),
        "{}",
        err[0].cause
    );
}

#[cfg(unix)]
#[test]
fn a_global_config_that_cannot_be_looked_up_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let s = Setup::new(
        &[("fast-gate.toml", TARGET)],
        &[("config.toml", "[defaults]\n")],
    );
    let home = s.home.path();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let blocked = std::fs::metadata(home.join("config.toml")).is_err();
    let result = s.load(&[], &[]);
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    if !blocked {
        return; // Running as root: permissions do not stop the lookup.
    }
    assert_eq!(result.expect_err("unreadable home")[0].code.id, "FG2002");
}

#[test]
fn an_override_does_not_hide_a_bad_value_below_it() {
    // A bad budget in the global config, and a bad tier in the project file, each under a good
    // override, still fail, each at its own file.
    let s = Setup::new(
        &[(
            "fast-gate.toml",
            &format!("[defaults]\ntier = \"warm\"\n{TARGET}"),
        )],
        &[("config.toml", "[defaults]\nbudget = \"soon\"\n")],
    );
    let err = s
        .load(&[("FASTGATE_BUDGET", "5s")], &[("defaults.tier", "heavy")])
        .expect_err("hidden faults");
    let got: Vec<_> = err
        .iter()
        .map(|d| {
            (
                d.code.id,
                d.location.as_ref().map(|l| l.file.display().to_string()),
            )
        })
        .collect();
    assert!(
        got.contains(&("FG2013", Some("fast-gate.toml".into()))),
        "{got:?}"
    );
    assert!(
        got.iter().any(
            |(c, f)| *c == "FG2014" && f.as_deref().is_some_and(|f| f.ends_with("config.toml"))
        ),
        "{got:?}"
    );
}

#[test]
fn a_fault_in_an_included_rule_names_its_place_in_that_file() {
    let s = Setup::new(
        &[
            (
                "fast-gate.toml",
                &format!(
                    "[project]\ninclude = [\"part.toml\"]\n[[rule]]\npaths = [\"a/**\"]\nowner = \"t\"\n{TARGET}"
                ),
            ),
            ("part.toml", "[[rule]]\npaths = \"b/**\"\nowner = \"t\"\n"),
        ],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("bad paths");
    let loc = err[0].location.as_ref().expect("located");
    assert_eq!(
        (err[0].code.id, loc.file.as_path(), loc.key.as_deref()),
        ("FG2011", Path::new("part.toml"), Some("rule[0].paths"))
    );
}

#[test]
fn a_name_keeps_the_file_that_wrote_it() {
    // The target is in the project file; the extra JSON sets its `reaches` and `covered-by`.
    let json = r#"{"target": {"t": {"reaches": ["u"], "covered-by": ["v"]}}}"#;
    let s = Setup::new(
        &[("fast-gate.toml", TARGET), ("fast-gate.extra.json", json)],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let t = &l.config.model.targets["t"];
    assert_eq!(t.source.file, Path::new("fast-gate.toml"));
    for name in [&t.reaches[0], &t.covered_by[0]] {
        assert_eq!(
            name.source.file,
            Path::new("fast-gate.extra.json"),
            "{}",
            name.name
        );
    }
    assert_eq!(
        t.reaches[0].source.key.as_deref(),
        Some("target.t.reaches[0]")
    );
}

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
fn a_bad_duration_from_a_variable_or_flag_names_it() {
    let s = Setup::new(&[("fast-gate.toml", TARGET)], &[]);
    let err = s
        .load(&[("FASTGATE_BUDGET", "soon")], &[])
        .expect_err("var");
    assert!(
        err[0].cause.contains("(from env FASTGATE_BUDGET)"),
        "{}",
        err[0].cause
    );
    let err = s.load(&[], &[("defaults.budget", "0s")]).expect_err("flag");
    assert!(
        err[0].cause.contains("(from flag --budget)"),
        "{}",
        err[0].cause
    );
}
