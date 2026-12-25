//! `min-version`: the oldest fastgate that a project's config takes.

use crate::config::form::{MAIN, Project};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{LoadOptions, Loaded, load};

const API: (&str, &str) = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");

/// Loads a project with this main file, as the release `running` does.
fn with(main: &str, running: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let project = Project::new(&[API, (MAIN, main)]);
    load(&LoadOptions {
        running_version: Some(running.to_owned()),
        ..project.options()
    })
}

#[test]
fn an_older_release_stops_before_it_reads_a_key_that_it_does_not_know() {
    let text = "min-version: 9.2.0\nfuture-section: { unknown: 1 }\n";
    let faults = with(text, "9.1.214").expect_err("an older release must stop");
    assert_eq!(faults.len(), 1, "stopped before unknown keys: {faults:?}");
    assert_eq!(faults[0].code.id, "FG2035");
    for version in ["9.2.0", "9.1.214"] {
        assert!(faults[0].cause.contains(version), "{}", faults[0].cause);
    }
    let same = with("min-version: 9.2.0\n", "9.2.0");
    assert!(same.is_ok(), "{:?}", same.err());
}

#[test]
fn a_min_version_is_a_whole_version_and_belongs_to_the_project() {
    let faults = with("min-version: '0.2'\n", "9.2.0").expect_err("no version");
    assert_eq!(faults[0].code.id, "FG2013", "{faults:?}");
    let home = [("fastgate.yaml", "min-version: 0.9.0\n")];
    let faults = Project::new(&[API]).home(&home).load();
    let faults = faults.expect_err("the home names no release");
    assert_eq!(
        (faults.len(), faults[0].code.id),
        (1, "FG2018"),
        "{faults:?}"
    );
}
