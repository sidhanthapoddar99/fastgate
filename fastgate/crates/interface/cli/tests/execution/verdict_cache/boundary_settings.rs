//! Boundary settings in complete runs: whether docs count, and a boundary's settings file, which
//! keys a pass like `fastgate.toml` and must be committed before a scoped pass is stored.

use crate::common::{Sample, commit, document};
use serde_json::Value;

const SETTINGS: &str = ".fastgate/boundaries/front/settings";

/// One target that reads `web/input`, in a boundary whose extra lines are `front`.
fn project(front: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!(
            "[boundary.front]\npaths = [\"web/**\"]\n{front}\n[target.ui]\nboundary = \"front\"\n\
             runner = \"command\"\ncommand = [\"cat\", \"web/input\"]\n"
        ),
    );
    for path in ["web/input", "web/README.md", "web/gen/out.txt"] {
        sample.write(path, "first");
    }
    sample
}

fn run(sample: &Sample, expected: &str) -> Value {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cache"]["state"], expected, "{doc}");
    doc
}

#[test]
fn a_doc_edit_keeps_the_pass_only_where_docs_are_excluded() {
    let excluded = project("");
    commit(excluded.dir.path(), "docs left out");
    run(&excluded, "fresh");
    excluded.write("web/README.md", "second");
    run(&excluded, "reused");

    let included = project("docs = \"include\"");
    commit(included.dir.path(), "docs counted");
    run(&included, "fresh");
    included.write("web/README.md", "second");
    run(&included, "fresh");
    run(&included, "reused");
}

#[test]
fn the_global_block_decides_for_a_boundary_that_sets_nothing() {
    let sample = project("");
    let config = sample.dir.path().join("fastgate.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    sample.write(
        "fastgate.toml",
        &format!("[boundaries]\ndocs = \"include\"\n{text}"),
    );
    commit(sample.dir.path(), "docs counted everywhere");
    run(&sample, "fresh");
    sample.write("web/README.md", "second");
    run(&sample, "fresh");
}

/// An uncommitted settings file never authorizes a scoped pass, and once committed its lines
/// decide what counts, as the same lines in `fastgate.toml` would.
#[test]
fn a_settings_file_must_be_committed_before_its_lines_decide_a_pass() {
    let sample = project("ignore = \"fastgate.file\"");
    sample.write(SETTINGS, "[ignore]\nweb/gen/\n");
    commit(sample.dir.path(), "settings file");
    run(&sample, "fresh");
    sample.write("web/gen/out.txt", "second");
    run(&sample, "reused");

    sample.write(SETTINGS, "[ignore]\nweb/gen/\n!web/gen/out.txt\n");
    crate::common::git(sample.dir.path(), &["add", "--", SETTINGS]);
    for _ in 0..2 {
        let doc = run(&sample, "fresh");
        let why = doc["targets"][0]["cache"]["why"].as_str().unwrap();
        assert!(why.contains("commit") && why.contains(SETTINGS), "{doc}");
    }
    commit(sample.dir.path(), "count the generated file");
    run(&sample, "fresh");
    run(&sample, "reused");
    sample.write("web/gen/out.txt", "third");
    run(&sample, "fresh");
}

#[test]
fn a_stray_settings_file_stops_the_run_with_its_code() {
    let sample = project("");
    sample.write(".fastgate/boundaries/back/settings", "[paths]\napi/\n");
    commit(sample.dir.path(), "stray");
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 2, "{doc}");
    let codes: Vec<_> = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(codes.iter().any(|code| code == "FG2053"), "{doc}");
}
