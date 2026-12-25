//! `general.check-updates` and `cache.run-graph`: keys of sections that projects share, which only
//! the machine sets.

use crate::config::common::{Setup, TARGET};
use fastgate_workspace::config::global::RunGraph;
use fastgate_workspace::config::show::{effective, global, set_values};
use fastgate_workspace::config::{Loaded, check_updates, load_global, run_graph};

const KEY: &str = "general.check-updates";
const OFF: &str = "[general]\ncheck-updates = false\n";

fn with_global(text: &str) -> Setup {
    Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", text)])
}

#[test]
fn it_is_on_until_the_machine_turns_it_off_and_off_when_the_file_does_not_load() {
    let none = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    assert!(check_updates(none.home.path()), "no file");
    for (text, looks) in [
        ("", true),
        ("[general]\ntier = \"heavy\"\n", true),
        ("[general]\ncheck-updates = true\n", true),
        (OFF, false),
        ("[general]\ncheck-updates = \"no\"\n", false),
        ("[general\n", false),
    ] {
        let s = with_global(text);
        assert_eq!(check_updates(s.home.path()), looks, "{text:?}");
    }
}

#[test]
fn the_run_graph_stands_beside_the_passes_until_the_machine_says_otherwise() {
    let none = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    assert_eq!(run_graph(none.home.path()), RunGraph::Beside, "no file");
    for (text, graph) in [
        ("[cache]\nreuse = \"whole\"\n", RunGraph::Beside),
        ("[cache]\nrun-graph = \"beside\"\n", RunGraph::Beside),
        ("[cache]\nrun-graph = \"decide\"\n", RunGraph::Decide),
        ("[cache]\nrun-graph = \"off\"\n", RunGraph::Off),
        ("[cache]\nrun-graph = false\n", RunGraph::Off),
        ("[cache\n", RunGraph::Off),
    ] {
        let s = with_global(text);
        assert_eq!(run_graph(s.home.path()), graph, "{text:?}");
    }
}

#[test]
fn a_project_can_not_set_the_run_graph_and_resolves_to_the_same_with_it() {
    let project = format!("[cache]\nrun-graph = \"off\"\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let faults = s.load(&[], &[]).expect_err("a machine key");
    assert_eq!((faults.len(), faults[0].code.id), (1, "FG2018"));
    let rest = "[cache]\nreuse = \"whole\"\n";
    let s = with_global(rest);
    let without = s.load(&[], &[]).expect("loads");
    let global = s.home.path().join("fastgate.toml");
    std::fs::write(global, format!("{rest}run-graph = \"off\"\n")).expect("write");
    let off = s.load(&[], &[]).expect("loads beside the shared keys");
    assert_eq!(resolved(&without), resolved(&off));
}

#[test]
fn every_file_of_a_project_is_refused_it_and_told_where_it_goes() {
    let project = format!("{OFF}{TARGET}");
    let includes = format!("[general]\ninclude = [\"part.toml\"]\n{TARGET}");
    for files in [
        vec![("fastgate.toml", project.as_str())],
        vec![("fastgate.toml", TARGET), ("fastgate.local.toml", OFF)],
        vec![("fastgate.toml", &includes), ("part.toml", OFF)],
        vec![
            ("fastgate.toml", TARGET),
            (
                "fastgate.extra.json",
                r#"{"general": {"check-updates": false}}"#,
            ),
        ],
    ] {
        let s = Setup::new(&files, &[]);
        let faults = s.load(&[], &[]).expect_err("a machine key");
        assert_eq!(faults.len(), 1, "{files:?}: {faults:?}");
        assert_eq!(faults[0].code.id, "FG2018", "{files:?}");
        let cause = &faults[0].cause;
        assert!(
            cause.contains(KEY) && cause.ends_with("set it in the global fastgate.toml"),
            "{cause}"
        );
    }
}

/// Everything a project resolves to: its merged values, its typed config, and for each target what
/// it runs with, which is where a pass key takes its settings from.
fn resolved(loaded: &Loaded) -> impl PartialEq + std::fmt::Debug {
    let values: Vec<_> = effective(loaded)
        .into_iter()
        .map(|row| (row.key, row.value))
        .collect();
    let targets: Vec<_> = loaded
        .config
        .runs
        .keys()
        .map(|name| loaded.target_settings_report(name))
        .collect();
    (
        values,
        loaded.project.clone(),
        loaded.config.clone(),
        targets,
        loaded.tree.to_json(),
    )
}

#[test]
fn turning_it_off_changes_nothing_a_project_or_a_target_resolves_to() {
    // The same file twice, the key on its last line, so every other value keeps its place.
    let rest = "[general]\ntier = \"heavy\"\nshow-insights = false\n";
    let s = with_global(rest);
    let without = s.load(&[], &[]).expect("loads");
    let global = s.home.path().join("fastgate.toml");
    std::fs::write(global, format!("{rest}check-updates = false\n")).expect("write");
    let off = s.load(&[], &[]).expect("loads beside the shared keys");
    assert!(off.warnings.is_empty(), "{:?}", off.warnings);
    assert!(!off.config.show_insights, "the shared keys still arrive");
    assert_eq!(resolved(&without), resolved(&off));
    let rows = set_values(&off).into_iter().chain(effective(&off));
    assert!(rows.into_iter().all(|row| row.key != KEY));
}

#[test]
fn the_machines_rows_show_it_and_leave_out_the_keys_that_projects_share() {
    let shown = |s: &Setup| {
        let rows = global(&load_global(s.home.path()).expect("loads")).expect("rows");
        assert!(rows.iter().all(|row| row.key != "general.tier"));
        let row = rows.into_iter().find(|row| row.key == KEY).expect("a row");
        (row.value, row.source.to_string())
    };
    let (value, source) = shown(&with_global(""));
    assert_eq!((value, &*source), (true.into(), "built-in default"));
    let (value, source) = shown(&with_global(OFF));
    assert_eq!(value, false);
    assert!(source.ends_with("fastgate.toml:2:17"), "{source}");
}

#[cfg(feature = "schema")]
#[test]
fn explain_gives_its_default_and_the_one_file_that_takes_it() {
    let explained = fastgate_workspace::config::explain::explain(KEY).expect("a known key");
    assert_eq!(explained.files, ["fastgate.toml (global)"]);
    assert_eq!(explained.kind, "boolean");
    assert_eq!(explained.default, Some(true.into()));
    assert!(
        explained.description.contains("once a day"),
        "{}",
        explained.description
    );
}

/// What the machine says about itself, or a file that is not there yet, leaves every pass as it is.
/// A failure under one of these would otherwise be out of sight under the next.
#[test]
fn a_pass_counts_what_projects_take_from_the_machine_s_file_and_nothing_else() {
    let none = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    let none = none.load(&[], &[]).expect("loads without a file");
    assert_eq!(none.from_machine(), "");
    for own in [
        "",
        "# a word\n",
        "[general]\ncheck-updates = false\nshow-insights = false\n",
        "[cache]\nrun-graph = \"decide\"\n",
        "[retention]\nhistory-days = 9\nmax-pass-bytes = 9000000\n",
        "[reserve]\ncpu = \"10%\"\n",
        "[ram]\nbudget = \"8GiB\"\n",
        "[resources]\ncontainer-memory = \"64MiB\"\n",
    ] {
        let s = with_global(own);
        let loaded = s.load(&[], &[]).expect("loads");
        assert_eq!(loaded.from_machine(), "", "{own:?}");
        let mut keyed = loaded.keyed_configs();
        assert!(
            !keyed.any(|file| file.starts_with(s.home.path())),
            "{own:?}"
        );
    }
    let of = |text| {
        with_global(text)
            .load(&[], &[])
            .expect("loads")
            .from_machine()
            .to_owned()
    };
    let taken = of("[cache]\npass-env = [\"OTHER\"]\n");
    assert!(taken.contains("OTHER"), "{taken}");
    let beside = of("[cache]\nrun-graph = \"off\"\npass-env = [\"OTHER\"]\n");
    assert_eq!(taken, beside);
}
