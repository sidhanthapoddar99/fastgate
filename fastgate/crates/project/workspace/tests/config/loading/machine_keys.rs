//! `general.check-updates`: a key of a section that projects share, which only the machine sets.

use crate::config::common::{Setup, TARGET};
use fastgate_workspace::config::show::{effective, global, set_values};
use fastgate_workspace::config::{Loaded, check_updates, load_global};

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
