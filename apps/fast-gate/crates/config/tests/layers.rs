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
        &[(
            "config.toml",
            "[defaults]\nbudget = \"1s\"\ntier = \"heavy\"\n",
        )],
    );
    let env = [("FASTGATE_BUDGET", "4s")];
    let flag = [("defaults.budget", "5s")];

    let all = s.load(&env, &flag).expect("loads");
    assert_eq!(all.config.budget, Duration::from_secs(5));
    assert_eq!(budget_source(&all), "flag --budget");
    // The global tier is not overridden anywhere, so it stands, with the global file as its source.
    assert_eq!(all.config.tier, Tier::Heavy);
    let tier = all.tree.at(&["defaults", "tier"]).expect("tier");
    assert!(
        tier.source.to_string().ends_with("config.toml:3:8"),
        "{}",
        tier.source
    );

    let no_flag = s.load(&env, &[]).expect("loads");
    assert_eq!(no_flag.config.budget, Duration::from_secs(4));
    assert_eq!(budget_source(&no_flag), "env FASTGATE_BUDGET");

    let no_env = s.load(&[], &[]).expect("loads");
    assert_eq!(no_env.config.budget, Duration::from_secs(3));
    assert_eq!(budget_source(&no_env), "fast-gate.extra.json:1:25");

    std::fs::remove_file(s.project.path().join("fast-gate.extra.json")).expect("rm");
    let no_extra = s.load(&[], &[]).expect("loads");
    assert_eq!(no_extra.config.budget, Duration::from_secs(2));
    assert_eq!(budget_source(&no_extra), "fast-gate.toml:2:10");

    std::fs::write(s.project.path().join("fast-gate.toml"), TARGET).expect("write");
    let global = s.load(&[], &[]).expect("loads");
    assert_eq!(global.config.budget, Duration::from_secs(1));
    assert!(budget_source(&global).ends_with("config.toml:2:10"));

    std::fs::remove_file(s.home.path().join("config.toml")).expect("rm");
    let builtin = s.load(&[], &[]).expect("loads");
    assert_eq!(builtin.config.budget, Duration::from_secs(30));
    assert_eq!(budget_source(&builtin), "built-in default");
    assert_eq!(
        builtin
            .layers
            .iter()
            .map(|l| l.kind.clone())
            .collect::<Vec<_>>(),
        [LayerKind::Project]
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
    assert_eq!(a.source.key.as_deref(), Some("rule[1]"));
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
