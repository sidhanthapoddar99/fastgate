//! Boundary settings in complete runs: whether docs count, and a boundary's own file and the ignore
//! list, which key a pass like `fastgate.toml` and must be committed before a scoped pass is reused.

use crate::common::{Sample, commit, document};
use serde_json::Value;

const FRONT: &str = ".fastgate/boundaries/front.toml";
const IGNORED: &str = ".fastignore";
const MADE: &str = "web/gen/out.txt";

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

#[track_caller]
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
    sample.write("fastgate.toml", "[boundaries]\ndocs = \"include\"\n");
    commit(sample.dir.path(), "docs counted everywhere");
    run(&sample, "fresh");
    sample.write("web/README.md", "second");
    run(&sample, "fresh");
}

/// Runs twice, and no pass answers, because `file` is not committed.
#[track_caller]
fn draft(sample: &Sample, file: &str) {
    for _ in 0..2 {
        let doc = run(sample, "fresh");
        let why = doc["targets"][0]["cache"]["why"].as_str().unwrap();
        assert!(why.contains(&format!("commit `{file}`")), "{doc}");
    }
}

/// `file` holding `first` does not count the generated file `made`, and holding `second` does.
/// Uncommitted, it never authorizes a scoped pass; once committed, its lines decide what counts.
#[track_caller]
fn decides_once_committed(sample: &Sample, file: &str, made: &str, [first, second]: [&str; 2]) {
    sample.write(file, first);
    commit(sample.dir.path(), "leave the generated files out");
    run(sample, "fresh");
    sample.write(made, "second");
    run(sample, "reused");

    sample.write(file, second);
    crate::common::git(sample.dir.path(), &["add", "--", file]);
    draft(sample, file);
    commit(sample.dir.path(), "count the generated file");
    run(sample, "reused");
    sample.write(made, "third");
    run(sample, "fresh");
}

#[test]
fn a_boundarys_file_must_be_committed_before_its_lines_decide_a_pass() {
    let sample = project("");
    let held = std::fs::read_to_string(sample.dir.path().join(FRONT)).unwrap();
    let with = |ignore: &str| format!("ignore = [{ignore}]\n{held}");
    let texts = [
        with("'web/gen/**'"),
        with("'web/gen/**', '!web/gen/out.txt'"),
    ];
    decides_once_committed(&sample, FRONT, MADE, [&texts[0], &texts[1]]);
}

#[test]
fn the_ignore_list_must_be_committed_before_its_lines_decide_a_pass() {
    let sample = project("");
    commit(sample.dir.path(), "no ignore list");
    // Git does not know this one yet.
    sample.write(IGNORED, "/web/README.md\n");
    draft(&sample, IGNORED);
    commit(sample.dir.path(), "a reviewed ignore list");
    run(&sample, "reused");
    let texts = ["web/gen/*\n", "web/gen/*\n!/web/gen/out.txt\n"];
    decides_once_committed(&sample, IGNORED, MADE, texts);
}

/// A folder may have the name of a secret. Its ignore list counts like any other, and the project
/// keeps its passes.
#[test]
fn an_ignore_list_in_a_folder_named_like_a_secret_decides_a_pass() {
    let sample = project("");
    let made = "web/api-key/gen/out.txt";
    sample.write(made, "first");
    let texts = ["gen/*\n", "gen/*\n!/gen/out.txt\n"];
    decides_once_committed(&sample, "web/api-key/.fastignore", made, texts);
}

#[test]
fn a_boundary_named_like_a_secret_keeps_its_pass() {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        "[boundary.private]\npaths = [\"web/**\"]\n[target.ui]\nboundary = \"private\"\n\
         runner = \"command\"\ncommand = [\"cat\", \"web/input\"]\n",
    );
    sample.write("web/input", "first");
    commit(sample.dir.path(), "a boundary for private pages");
    run(&sample, "fresh");
    run(&sample, "reused");
}

/// A run that stops on the config, with the one code it names.
fn stops(sample: &Sample, code: &str) -> String {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 2, "{doc}");
    let found = doc["diagnostics"].as_array().unwrap();
    let found = found.iter().find(|d| d["code"] == code);
    let found = found.unwrap_or_else(|| panic!("no {code}: {doc}"));
    found.to_string()
}

#[test]
fn a_stray_file_among_the_boundaries_stops_the_run_with_its_code() {
    let sample = project("");
    sample.write(".fastgate/boundaries/back.txt", "paths = ['api/**']\n");
    commit(sample.dir.path(), "stray");
    assert!(stops(&sample, "FG2053").contains("back.txt"));
}

#[test]
fn a_project_of_the_older_layout_is_told_how_to_convert_it() {
    let sample = project("");
    sample.write(".fastgate/boundaries/back/settings", "[paths]\napi/\n");
    commit(sample.dir.path(), "an older layout");
    assert!(stops(&sample, "FG2057").contains("fastgate config migrate"));
}
