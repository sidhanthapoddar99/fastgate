//! Tests for `--set <key>=<value>`: it takes the words of the project's files, wins over them, and
//! refuses what it cannot place (`FG2038`).

use crate::config::form::{MAIN, Project, texts};
use fastgate_workspace::config::show::set_values;
use fastgate_workspace::config::{
    DebugInfo, FlagValue, LoadOptions, Loaded, OptLevel, RunKind, load,
};
use std::time::Duration;

const RUST: (&str, &str) = (
    ".fastgate/languages/rust.yaml",
    "profile: { opt-level: 1, debug: 2 }\n",
);
const API: (&str, &str) = (
    ".fastgate/boundaries/api.yaml",
    "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
     test:\n  unit: { case-limit: 20s }\n\
     custom:\n  cmd: { type: test, run: [make], report: junit }\n",
);

fn project() -> Project {
    Project::new(&[
        RUST,
        API,
        (
            "Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("src/lib.rs", "#[test]\nfn works() {}\n"),
    ])
}

fn set(values: &[&str]) -> Loaded {
    let loaded = project().set(values);
    loaded.unwrap_or_else(|faults| panic!("{}", texts(&faults).join("\n")))
}

fn with_overrides() -> Loaded {
    set(&[
        "checks.case-limit=12s",
        "checks.case-limit=7s",
        "checks.fail-fast=false",
        "checks.variables.mode=strict",
        "languages.rust.profile.debug=project",
        "languages.rust.profile.opt-level=0",
        "languages.rust.profile.incremental=true",
        "api.unit.case-limit=9s",
        "api.unit.parallel=false",
        "api.cmd.parallel=true",
        "api.cmd.limit=5m",
    ])
}

#[test]
fn set_overrides_typed_keys_bare_words_and_later_wins() {
    let loaded = with_overrides();
    assert_eq!(loaded.config.budget, Duration::from_secs(7));
    assert!(!loaded.config.fail_fast);
    assert!(loaded.config.strict_env);

    let cmd = &loaded.config.runs["api.cmd"];
    assert_eq!(cmd.budget, Some(Duration::from_secs(7)));
    assert_eq!(cmd.timeout, Duration::from_secs(300));
    assert_eq!(cmd.settings.run.parallel, Some(true));
    assert_eq!(cmd.settings.run.timeout_ms, 300_000);
}

#[test]
fn set_reaches_the_profile_of_the_rust_tests_and_names_the_flag() {
    let loaded = with_overrides();
    let unit = &loaded.config.runs["api.unit"];
    assert_eq!(unit.budget, Some(Duration::from_secs(9)));
    assert_eq!(unit.settings.run.budget_ms, Some(9_000));
    assert_eq!(unit.settings.run.parallel, Some(false));
    let profile = &unit.settings.build.profile;
    assert_eq!(profile.debug, None);
    assert_eq!(profile.opt_level, Some(OptLevel::Level(0)));
    assert_eq!(profile.incremental, Some(true));
    let RunKind::Rust(rust) = &unit.kind else {
        panic!("expected the Rust tests");
    };
    assert_eq!(rust.build.settings, unit.settings.build);

    let rows = set_values(&loaded);
    let key = "languages.rust.profile.debug";
    let row = rows.iter().find(|row| row.key == key).expect("a row");
    assert_eq!(row.value, "project");
    let flag = format!("flag --set {key}=project");
    assert_eq!(row.source.to_string(), flag);
    assert_eq!(row.overrides.len(), 1);
}

#[test]
fn a_set_wins_over_the_flag_before_it_and_a_number_is_as_good_as_its_word() {
    let project = project();
    let loaded = load(&LoadOptions {
        flags: vec![
            FlagValue::option("checks.case-limit", "5s"),
            FlagValue::set("checks.case-limit=11s"),
        ],
        ..project.options()
    });
    let budget = loaded.expect("loads").config.budget;
    assert_eq!(budget, Duration::from_secs(11));

    let number = set(&["languages.rust.profile.debug=0"]);
    let word = set(&["languages.rust.profile.debug=none"]);
    let settings = |loaded: &Loaded| loaded.config.runs["api.unit"].settings.clone();
    assert_eq!(
        settings(&number).build.profile.debug,
        Some(DebugInfo::Level(0))
    );
    assert_eq!(settings(&number), settings(&word));
}

#[test]
fn set_refuses_what_is_no_key_of_the_project_and_what_belongs_to_the_computer() {
    let no_key = "is no key of `fastgate.yaml` and no boundary";
    for (arg, says) in [
        ("ram.budget=0", no_key),
        ("retention.cache-days=1", no_key),
        ("target.api.budget=5s", no_key),
        ("missing.unit.case-limit=5s", no_key),
        ("reserve.disk-floor=1GiB", "belongs to the computer"),
        ("no_equals_here", "expected `<key>=<value>`"),
        ("=value", "key before `=` is empty"),
    ] {
        let err = project().set(&[arg]).map(|_| ()).expect_err(arg);
        assert_eq!(
            (err.len(), err[0].code.id),
            (1, "FG2038"),
            "{arg}: {err:#?}"
        );
        assert!(err[0].cause.contains(says), "{arg}: {}", err[0].cause);
    }
}

#[test]
fn a_value_that_a_file_could_not_hold_is_refused_and_a_later_set_does_not_hide_it() {
    let last = "api.unit.parallel=true";
    for arg in [
        "checks.case-limit=",
        "checks.case-limit=\"5s",
        "api.unit.parallel=2",
        "api.unit.warp=2",
        "api.unit.language=go",
    ] {
        for values in [&[arg][..], &[arg, last]] {
            assert!(project().set(values).is_err(), "{values:?}");
        }
    }
    let (early, late) = ("checks.case-limit=soon", "checks.case-limit=5s");
    assert!(project().set(&[early, late]).is_err());
}

#[test]
fn run_reserve_stays_out_of_project_files_even_with_a_flag() {
    let project = Project::new(&[API, (MAIN, "reserve: { cpu: 1 }\n")]);
    assert!(project.load().is_err());
    assert!(project.set(&["reserve.cpu=0"]).is_err());
}

#[test]
fn run_reserve_validates_each_value_and_allows_only_three_keys() {
    let home = [("fastgate.yaml", "reserve: { cpu: 20%, memory: 3GiB }\n")];
    let project = project().home(&home);
    for invalid in [
        "reserve.cpu=101%",
        "reserve.cpu=-1",
        "reserve.memory=bogus",
        "reserve.memory-floor=2",
        "reserve.disk-floor=1GiB",
        "reserve.starve-after=1s",
    ] {
        assert!(project.set(&[invalid]).is_err(), "{invalid}");
    }
    let loaded = project.set(&[
        "reserve.cpu=10%",
        "reserve.cpu=0",
        "reserve.memory-floor=512MiB",
        "checks.case-limit=1s",
    ]);
    let loaded = loaded.expect("loads");
    assert_eq!(loaded.config.budget, Duration::from_secs(1));
    let rows = set_values(&loaded);
    let cpu = rows.iter().find(|row| row.key == "reserve.cpu");
    let cpu = cpu.expect("the reserve");
    assert_eq!(cpu.value, "0");
    assert_eq!(cpu.overrides[0].value, "20%");
}
