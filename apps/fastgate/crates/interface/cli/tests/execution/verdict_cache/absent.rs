//! An absent declared input is checked by its own path. A folder the run makes beside it, as Cargo
//! makes its output folder next to the absent optional configs, and an unrelated file a search
//! folder gains during the run both leave it absent, so the run stores its pass and the next run
//! reuses it. The input itself appearing, between runs or during one, never reuses a pass.

use super::*;

/// The fixture's search path behind `bin`, a folder outside the checkout that starts empty.
fn search_behind(f: &mut Fixture, bin: &Path) {
    let folders = std::iter::once(bin.to_owned()).chain(std::env::split_paths(FIXTURE_PATH));
    f.search = std::env::join_paths(folders).unwrap();
}

/// Whether the run stored the pass it proved, which its cache note's why ends by saying.
fn stored(report: &Value) -> bool {
    report["targets"][0]["cache"]["why"]
        .as_str()
        .is_some_and(|why| why.ends_with("a verified pass was stored"))
}

/// The next run matches the pass `first` stored: it reuses it, or draws it for a verification
/// sample, which runs fresh.
fn next_matches(f: &Fixture, first: &Value) {
    let next = f.run("one");
    let cache = &next["targets"][0]["cache"];
    assert!(
        matches!(cache["state"].as_str(), Some("reused" | "sampled")),
        "{next}"
    );
    assert_eq!(cache["origin"], first["run_id"], "{next}");
}

#[test]
fn a_folder_made_beside_absent_inputs_during_the_run_keeps_its_pass() {
    let f = Fixture::new();
    f.write(".gitignore", "/node_modules/\n/target/\n");
    assert!(!f.root().join("fastgate.local.toml").exists());
    let first = f.run_held(|f| fs::create_dir_all(f.root().join("target/debug")).unwrap());
    assert!(stored(&first), "{first}");
    next_matches(&f, &first);
}

#[test]
fn a_search_folder_that_gains_an_unrelated_file_during_the_run_keeps_its_pass() {
    let mut f = Fixture::new();
    let bin = tempfile::tempdir().unwrap();
    search_behind(&mut f, bin.path());
    let first = f.run_held(|_| fs::write(bin.path().join("unrelated"), "self-updated").unwrap());
    assert!(stored(&first), "{first}");
    next_matches(&f, &first);
}

#[test]
fn an_absent_config_that_appears_between_runs_runs_fresh() {
    Fixture::new().changed(|f| f.write("fastgate.local.toml", "# now present\n"));
}

#[test]
fn a_tool_that_appears_earlier_on_the_search_path_runs_fresh() {
    let mut f = Fixture::new();
    let bin = tempfile::tempdir().unwrap();
    search_behind(&mut f, bin.path());
    f.changed(|_| std::os::unix::fs::symlink("/bin/sh", bin.path().join("sh")).unwrap());
}

#[test]
fn an_absent_input_that_appears_during_the_run_stores_no_pass() {
    for (name, text) in [
        ("optional.in", "now present"),
        ("fastgate.local.toml", "# now present\n"),
        // A file new to a folder a glob lists is caught by listing the folder again.
        ("migrations/002.sql", "select 2;"),
    ] {
        let f = Fixture::new();
        let first = f.run_held(|f| f.write(name, text));
        assert!(!stored(&first), "{first}");
        let next = f.run("one");
        assert_eq!(f.count(), 2, "{name}: {next}");
        assert_eq!(next["targets"][0]["cache"]["state"], "fresh", "{next}");
    }
}
