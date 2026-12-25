//! The targets whose suite one test tool runs, and the reuse keys.

use crate::config::common::{Setup, TARGET};
use crate::config::form::{MAIN, Project};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::config::{Loaded, RunKind, SuiteTool};

const SUITES: &str = include_str!("../fixtures/suite-keys.toml");

#[test]
fn a_target_with_nothing_but_its_runner_loads_as_a_suite_of_that_tool() {
    for runner in SuiteTool::NAMES {
        let config = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = '{runner}'\n"
        );
        let loaded = Setup::new(&[("fastgate.toml", &config)], &[])
            .load(&[], &[])
            .unwrap_or_else(|faults| panic!("{runner}: {faults:#?}"));
        let RunKind::Suite(suite) = &loaded.config.runs["t"].kind else {
            panic!("{runner} is no suite");
        };
        assert_eq!(suite.tool.name(), runner);
    }
}

#[test]
fn the_sample_of_every_suite_key_has_no_fault() {
    if let Err(faults) = Setup::new(&[("fastgate.toml", SUITES)], &[]).load(&[], &[]) {
        panic!("{faults:#?}");
    }
}

#[test]
fn cache_inputs_takes_three_words_and_is_auto_when_no_file_sets_it() {
    let load = |line: &str| {
        let config = format!("{TARGET}{line}\n");
        Setup::new(&[("fastgate.toml", &config)], &[]).load(&[], &[])
    };
    for (line, want) in [
        ("", CacheInputs::Auto),
        ("cache-inputs = 'auto'", CacheInputs::Auto),
        ("cache-inputs = 'declared'", CacheInputs::Declared),
        ("cache-inputs = 'never'", CacheInputs::Never),
    ] {
        let loaded = load(line).expect("loads");
        assert_eq!(loaded.project.target["t"].value.cache_inputs, want);
    }
    let faults = load("cache-inputs = 'always'").expect_err("refused");
    assert_eq!(faults.len(), 1, "{faults:#?}");
}

/// A command that names these images as the ones it starts itself.
fn with_images(images: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let own = format!(
        "paths: ['**']\ncustom:\n  t: {{ type: test, run: [make], container-images: [{images}] }}\n"
    );
    Project::new(&[(".fastgate/boundaries/own.yaml", &own)]).load()
}

#[test]
fn container_images_are_names_and_no_options_patterns_or_variables() {
    let names = "'postgres:17', 'r.example:5000/a_b/c.d@sha256:0f', '0f3a'";
    let loaded = with_images(names).expect("loads");
    let own = &loaded.project.target["own.t"].value;
    assert_eq!(own.container_images.len(), 3);
    for image in ["", "--all", "db:${TAG}", "postgres 17", "db:*"] {
        let faults = with_images(&format!("'{image}'")).expect_err("refused");
        assert_eq!(faults.len(), 1, "{image}: {faults:#?}");
        assert_eq!(faults[0].code.id, "FG2013", "{image}: {faults:#?}");
    }
}

fn with_reuse(project: &str, local: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let own = (".fastgate/boundaries/own.yaml", "paths: ['**']\n");
    let checkout = ".fastgate/local/fastgate.yaml";
    Project::new(&[own, (MAIN, project), (checkout, local)]).load()
}

#[test]
fn reuse_takes_a_word_or_a_flag_and_the_file_of_this_checkout_wins() {
    use fastgate_workspace::config::Reuse::{Nothing, Parts, Whole};
    for (project, local, want) in [
        ("", "", Parts),
        ("checks: { reuse: true }", "", Parts),
        ("checks: { reuse: whole }", "", Whole),
        ("checks: { reuse: false }", "", Nothing),
        ("", "checks: { reuse: false }", Nothing),
        (
            "checks: { reuse: false }",
            "checks: { reuse: whole }",
            Whole,
        ),
    ] {
        let loaded = with_reuse(project, local).expect("loads");
        assert_eq!(loaded.config.reuse, want, "{local} over {project}");
    }
    for (line, code, found) in [
        ("checks: { reuse: never }", "FG2013", "the string `never`"),
        ("checks: { reuse: 1 }", "FG2011", "integer `1`"),
    ] {
        let faults = with_reuse(line, "").expect_err("refused");
        assert_eq!(faults.len(), 1, "{faults:#?}");
        let want = format!("`checks.reuse`: expected \"whole\", true or false, found {found}");
        assert_eq!((faults[0].code.id, &*faults[0].cause), (code, &*want));
    }
}

/// The removed trial stops the load and says to delete the line, so a project that still asks for
/// it never runs as if it had kept less or more than it asked.
#[test]
fn reuse_opened_was_removed_and_stops_the_load() {
    let faults = with_reuse("checks: { reuse: opened }", "").expect_err("refused");
    assert_eq!(faults.len(), 1, "{faults:#?}");
    let cause = &faults[0].cause;
    assert!(
        cause.contains("`reuse = \"opened\"` was a trial and has been removed"),
        "{cause}"
    );
    assert!(cause.contains("Delete the line"), "{cause}");
}

/// The limit of one language's tests stands in its own file and reaches no other language.
#[test]
fn a_languages_file_sets_no_limit_of_another_language() {
    let project = |python: &str| {
        let api = "language: go\npaths: ['**']\ntest: { unit: {} }\n";
        let files = [
            ("go.mod", "module example.com/api\n\ngo 1.24\n"),
            ("api_test.go", "package api\n"),
            (".fastgate/boundaries/api.yaml", api),
            (".fastgate/languages/python.yaml", python),
        ];
        Project::new(&files)
    };
    let loaded = project("case-limit: 9s\n").loaded();
    let budget = loaded.config.runs["api.unit"].budget;
    assert_eq!(budget.expect("a limit").as_secs(), 30);
    let faults = project("case-limit: '9'\n").load().map(|_| ());
    let faults = faults.expect_err("refused");
    assert_eq!(faults.len(), 1, "{faults:#?}");
    assert_eq!(faults[0].code.id, "FG2014");
}
