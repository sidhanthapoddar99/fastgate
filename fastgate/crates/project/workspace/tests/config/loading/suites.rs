//! The targets whose suite one test tool runs, and the reuse keys.

use crate::config::common::{Setup, TARGET};
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::config::view::explain_target::explain_target;
use fastgate_workspace::config::{RunKind, SuiteTool};

const SUITES: &str = include_str!("../fixtures/suite-keys.toml");

/// A runner this version cannot run is the one fault of its target. One it can run loads.
#[test]
fn a_suite_loads_only_when_this_version_can_run_its_tool() {
    for runner in SuiteTool::NAMES {
        let config = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = '{runner}'\n"
        );
        match Setup::new(&[("fastgate.toml", &config)], &[]).load(&[], &[]) {
            Ok(loaded) => {
                let RunKind::Suite(suite) = &loaded.config.runs["t"].kind else {
                    panic!("{runner} is no suite");
                };
                assert_eq!(suite.tool.name(), runner);
            }
            Err(faults) => {
                assert_eq!(faults.len(), 1, "{faults:#?}");
                let at = faults[0].location.as_ref().and_then(|at| at.key.as_deref());
                assert_eq!((faults[0].code.id, at), ("FG2040", Some("target.t.runner")));
                assert_eq!(
                    faults[0].cause,
                    format!("`target.t`: runner `{runner}` is not built yet in this version")
                );
            }
        }
    }
}

#[test]
fn the_sample_of_every_suite_key_has_no_fault_but_an_unbuilt_runner() {
    if let Err(faults) = Setup::new(&[("fastgate.toml", SUITES)], &[]).load(&[], &[]) {
        assert!(faults.iter().all(|d| d.code.id == "FG2040"), "{faults:#?}");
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

#[test]
fn container_images_are_names_and_no_options_patterns_or_variables() {
    let load = |text: &str, images: &str| {
        let config = format!("{text}container-images = [{images}]\n");
        Setup::new(&[("fastgate.toml", &config)], &[]).load(&[], &[])
    };
    let names = "'postgres:17', 'r.example:5000/a_b/c.d@sha256:0f', '0f3a'";
    let loaded = load(TARGET, names).expect("loads");
    assert_eq!(loaded.project.target["t"].value.container_images.len(), 3);
    for image in ["", "--all", "db:${TAG}", "postgres 17", "db:*"] {
        let faults = load(TARGET, &format!("'{image}'")).expect_err("refused");
        assert_eq!(faults.len(), 1, "{image}: {faults:#?}");
        assert_eq!(faults[0].code.id, "FG2013", "{image}: {faults:#?}");
    }
    let tool = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'ruff'\nversion = '0.14.9'\nrung = 'lint'\n";
    let faults = load(tool, "'postgres:17'").expect_err("a tool starts no container");
    assert!(faults.iter().any(|d| d.code.id == "FG6002"), "{faults:#?}");
}

#[test]
fn reuse_takes_a_word_or_a_flag_and_a_project_wins_over_the_machine() {
    use fastgate_workspace::config::Reuse::{Nothing, Parts, Whole};
    let load = |project: &str, machine: &str| {
        let config = format!("{project}\n{TARGET}");
        Setup::new(&[("fastgate.toml", &config)], &[("fastgate.toml", machine)]).load(&[], &[])
    };
    for (project, machine, want) in [
        ("", "", Parts),
        ("cache.reuse = true", "", Parts),
        ("cache.reuse = 'whole'", "", Whole),
        ("cache.reuse = false", "", Nothing),
        ("", "cache.reuse = false", Nothing),
        ("cache.reuse = 'whole'", "cache.reuse = false", Whole),
    ] {
        let loaded = load(project, machine).expect("loads");
        assert_eq!(loaded.config.reuse, want, "{project} over {machine}");
    }
    for (line, code, found) in [
        ("cache.reuse = 'never'", "FG2013", "the string `never`"),
        ("cache.reuse = 1", "FG2011", "integer `1`"),
    ] {
        let faults = load(line, "").expect_err("refused");
        assert_eq!(faults.len(), 1, "{faults:#?}");
        let want = format!("`cache.reuse`: expected \"whole\", true or false, found {found}");
        assert_eq!((faults[0].code.id, &*faults[0].cause), (code, &*want));
    }
}

/// The removed trial stops the load and says to delete the line, so a project that still asks for
/// it never runs as if it had kept less or more than it asked.
#[test]
fn reuse_opened_was_removed_and_stops_the_load() {
    let config = format!("cache.reuse = 'opened'\n{TARGET}");
    let faults = Setup::new(&[("fastgate.toml", &config)], &[])
        .load(&[], &[])
        .expect_err("refused");
    assert_eq!(faults.len(), 1, "{faults:#?}");
    let cause = &faults[0].cause;
    assert!(
        cause.contains("`reuse = \"opened\"` was a trial and has been removed"),
        "{cause}"
    );
    assert!(cause.contains("Delete the line"), "{cause}");
}

/// The limits of one language's tests stand in its own table, as Go's do, and reach no other.
#[test]
fn a_languages_test_table_sets_no_limit_of_another_language() {
    let config = "python.test.budget = '9s'\ntypescript.test.parallel = false\n\
                  [boundary.lane]\npaths=['**']\n[target.go]\nboundary='lane'\nrunner = 'go'\n";
    let loaded = Setup::new(&[("fastgate.toml", config)], &[])
        .load(&[], &[])
        .expect("loads");
    assert_eq!(loaded.config.runs["go"].budget.unwrap().as_secs(), 30);
    for (key, applies) in [
        ("test.budget", true),
        ("go.test.budget", true),
        ("python.test.budget", false),
        ("typescript.test.parallel", false),
        ("budget", true),
    ] {
        let told = explain_target(&loaded, "go", key).expect("explains");
        assert_eq!(told.applies, applies, "{key}");
    }
    let bad = format!("python.test.budget = '9'\n{TARGET}");
    let faults = Setup::new(&[("fastgate.toml", &bad)], &[])
        .load(&[], &[])
        .expect_err("refused");
    assert_eq!(faults.len(), 1, "{faults:#?}");
    assert_eq!(faults[0].code.id, "FG2014");
}
