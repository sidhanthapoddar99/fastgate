//! A Rust target in a project with a reads table keeps its pass after an edit that none of its
//! programs is built from or reads: a document outside every package. An edit to a file the table
//! names, to a package's file, or a file added anywhere runs it again. Without the table, or with
//! one that lets a program read anything, every edit runs it, as before.

use super::rust::run_targets;
use crate::common::{Sample, assert_reused, commit, document};
use serde_json::Value;
use std::fs;
use std::path::Path;

mod findings;
mod go;
mod sources;

/// Writes the package `name` into the workspace at `dir`: its test counts its runs in a file Git
/// never lists, with `top` above it and `body` inside it, where `root` is the workspace's folder.
fn package(dir: &Path, name: &str, top: &str, body: &str) {
    let folder = dir.join("crates").join(name);
    fs::create_dir_all(folder.join("src")).unwrap();
    let manifest = format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n");
    fs::write(folder.join("Cargo.toml"), manifest).unwrap();
    let test = format!(
        "{top}\n#[test]\nfn counted() {{\n    use std::io::Write;\n    let root = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../..\");\n    \
         let mut file = std::fs::OpenOptions::new().create(true).append(true)\n        \
         .open(format!(\"{{root}}/.git/ran-{name}\")).unwrap();\n    file.write_all(b\"ran\\n\").unwrap();\n    {body}\n}}\n"
    );
    fs::write(folder.join("src/lib.rs"), test).unwrap();
}

/// Package `a` reads a data file outside its own folder and fails when it does not say `ok`.
const READS_DATA: &str = "assert_eq!(std::fs::read_to_string(format!(\"{root}/data/input.txt\")).unwrap().trim(), \"ok\");";

fn project(table: Option<&str>) -> Sample {
    project_with(table, |_| {})
}

/// The fixture, shaped further by `shape` before its first commit.
fn project_with(table: Option<&str>, shape: impl FnOnce(&Path)) -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    package(dir, "a", "", READS_DATA);
    // Package `b` is built from a document outside every package, which only the compiler names.
    package(
        dir,
        "b",
        "const DOC: &str = include_str!(\"../../../docs/included.md\");",
        "assert_eq!(DOC.trim(), \"ok\");",
    );
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['crates/a', 'crates/b']\n",
    )
    .unwrap();
    fs::write(
        dir.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\n\n[[package]]\nname = 'b'\nversion = '0.1.0'\n",
    )
    .unwrap();
    fs::create_dir_all(dir.join("data")).unwrap();
    fs::write(dir.join("data/input.txt"), "ok\n").unwrap();
    fs::create_dir_all(dir.join("docs")).unwrap();
    fs::write(dir.join("docs/notes.md"), "notes\n").unwrap();
    fs::write(dir.join("docs/included.md"), "ok\n").unwrap();
    fs::write(dir.join(".gitignore"), "/target\n").unwrap();
    fs::write(
        dir.join("fastgate.toml"),
        "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n",
    )
    .unwrap();
    if let Some(table) = table {
        fs::create_dir_all(dir.join(".fastgate")).unwrap();
        fs::write(dir.join(".fastgate/reads.toml"), table).unwrap();
    }
    shape(dir);
    commit(dir, "reads table fixture");
    sample
}

fn runs(sample: &Sample, name: &str) -> usize {
    let file = sample.dir.path().join(format!(".git/ran-{name}"));
    fs::read_to_string(file).unwrap_or_default().lines().count()
}

/// The exit code and report of a run, and how many times each package's test ran in it.
fn run(sample: &Sample) -> (i32, Value, [usize; 2]) {
    let before = [runs(sample, "a"), runs(sample, "b")];
    let (exit, report) = run_targets(sample, &[], &["rust"], &[]);
    let after = [runs(sample, "a"), runs(sample, "b")];
    (exit, report, [after[0] - before[0], after[1] - before[1]])
}

fn ran(sample: &Sample) -> Value {
    let (exit, report, counts) = run(sample);
    assert_eq!(exit, 0, "{report}");
    assert_eq!(counts, [1, 1], "{report}");
    report
}

fn kept(sample: &Sample) {
    let (exit, report, counts) = run(sample);
    assert_eq!(exit, 0, "{report}");
    assert_eq!(counts, [0, 0], "{report}");
    assert_reused(&report, &["rust"]);
}

const TABLE: &str = "[rust]\n\"a\" = [\"data/**\"]\n";

/// The report of a run and the log of its target, where a failure's own words lie.
fn said(report: &Value) -> String {
    let log = report["targets"][0]["log"].as_str();
    let log = log.and_then(|path| fs::read_to_string(path).ok());
    format!("{report}\n{}", log.unwrap_or_default())
}

/// A run after an edit that the tests read: the target keeps no pass and fails, for `because`
/// alone: an assertion's or a compiler's own words.
#[track_caller]
fn fails_with(sample: &Sample, because: &str) {
    let (exit, report, _) = run(sample);
    assert_ne!(report["targets"][0]["cache"]["state"], "reused", "{report}");
    assert!(matches!(exit, 1 | 3), "{report}");
    let said = said(&report);
    assert!(
        said.contains(because),
        "the run did not fail because of `{because}`: {said}"
    );
}

#[test]
fn an_edit_no_program_reads_keeps_the_pass_and_any_other_runs_the_target() {
    let sample = project(Some(TABLE));
    ran(&sample);
    kept(&sample);

    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);

    sample.write("docs/included.md", "changed\n");
    let (exit, report, counts) = run(&sample);
    assert_ne!(exit, 0, "the compiler read the changed document: {report}");
    assert_eq!(counts[1], 1, "{report}");
    // The build's own record of the document answers for it, under the same key, so the failure
    // there leaves that key without a pass until a run proves it again.
    sample.write("docs/included.md", "ok\n");
    ran(&sample);
    kept(&sample);

    sample.write("crates/b/src/extra.txt", "a new file in a package\n");
    ran(&sample);
    kept(&sample);

    sample.write("docs/new.md", "a new document\n");
    ran(&sample);
    kept(&sample);

    sample.write("data/input.txt", "broken\n");
    let (exit, report, counts) = run(&sample);
    assert_ne!(
        exit, 0,
        "the changed data file fails the test that reads it: {report}"
    );
    assert_eq!(counts[0], 1, "{report}");

    // Undone, the edit leaves the checkout as a pass proved it.
    sample.write("data/input.txt", "ok\n");
    kept(&sample);
    sample.write(
        ".fastgate/reads.toml",
        "[rust]\n\"a\" = [\"data/**\"]\n\"b\" = [\"docs/**\"]\n",
    );
    ran(&sample);
    sample.write("docs/notes.md", "notes read by b now\n");
    ran(&sample);
}

#[test]
fn without_a_table_that_narrows_every_edit_runs_the_target() {
    for table in [
        None,
        Some("[rust]\n\"a\" = [\"**\"]\n"),
        Some("[rust]\n\"a\" = [\n"),
    ] {
        let sample = project(table);
        ran(&sample);
        kept(&sample);
        sample.write("docs/notes.md", "other notes\n");
        let report = ran(&sample);
        assert!(
            report["targets"][0]["reused"].is_null(),
            "{table:?}: {report}"
        );
    }
}

#[test]
fn a_wrapper_from_the_checkout_keeps_every_file_counting() {
    // A case wrapper needs no such test: its target never keeps a pass.
    let sample = project(Some("[rust]\n\"a\" = [\"data/**\"]\n"));
    let dir = sample.dir.path();
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/wrap.sh"), "exec \"$@\"\n").unwrap();
    // The programs run in their package's folder, so the wrapper is named from the root.
    let config = format!(
        "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\nwrap = ['sh', '{}']\n",
        dir.join("scripts/wrap.sh").display()
    );
    fs::write(dir.join("fastgate.toml"), config).unwrap();
    commit(dir, "a wrapper");
    ran(&sample);
    kept(&sample);
    sample.write("scripts/wrap.sh", "# reads what it likes\nexec \"$@\"\n");
    let report = ran(&sample);
    assert!(report["targets"][0]["reused"].is_null(), "{report}");
}

#[test]
fn a_read_the_table_leaves_out_is_seen_only_by_a_fresh_run() {
    // The table is the project's promise: here it leaves out what `a` reads, so the edit keeps a
    // pass that a fresh run would not give. This is the one way the table can be wrong, and the
    // reason `fastgate check` and the sampled reruns check it.
    let sample = project(Some("[rust]\n\"b\" = [\"docs/**\"]\n"));
    ran(&sample);
    sample.write("data/input.txt", "broken\n");
    kept(&sample);
    let (exit, report) = run_targets(&sample, &["--no-cache"], &["rust"], &[]);
    assert_ne!(exit, 0, "a fresh run sees the edit: {report}");
}

#[test]
fn the_check_names_each_entry_that_does_not_fit_the_project() {
    let sample = project(Some(
        "[rust]\n\"a\" = [\"data/**\"]\n\"nobody\" = [\"data/**\"]\n\"a --test gone\" = [\"data/**\"]\n\"b\" = [\"moved/*.txt\"]\n",
    ));
    let out = sample
        .kept_command()
        .args(["check", "--json"])
        .output()
        .expect("the binary runs");
    let (found, exit) = document(&out);
    assert_eq!(exit, 2, "{found}");
    let diagnostics = found["diagnostics"].as_array().unwrap();
    let causes: Vec<_> = diagnostics
        .iter()
        .filter(|it| it["code"] == "FG4016")
        .map(|it| it["cause"].as_str().unwrap().to_owned())
        .collect();
    let says = [
        "no package `nobody`",
        "has no program `a --test gone`",
        "`moved/*.txt` matches no tracked file",
    ];
    assert_eq!(causes.len(), says.len(), "{causes:?}");
    for said in says {
        assert!(
            causes.iter().any(|cause| cause.contains(said)),
            "{said}: {causes:?}"
        );
    }
}

#[test]
fn reads_table_checks_native_suite_targets_and_globs_by_language() {
    let sample = Sample::new();
    sample.write("fastgate.toml", "[target.test]\nrunner='bun'\n[target.py]\nrunner='pytest'\n[target.unit]\nrunner='vitest'\n[target.other]\nrunner='jest'\n");
    sample.write(
        ".fastgate/reads.toml",
        "[web]\ntest=[]\nunit=[]\nother=[]\npy=[]\n'*'=['lost/**']\n[python]\npy=[]\ngone=[]\n",
    );
    commit(sample.dir.path(), "suite reads");
    let output = sample
        .kept_command()
        .args(["check", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = document(&output);
    assert_eq!(exit, 2, "{doc}");
    let faults: Vec<_> = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "FG4016")
        .map(|d| d["cause"].as_str().unwrap())
        .collect();
    assert_eq!(faults.len(), 3, "{faults:?}");
    for text in ["`py`", "`gone`", "`lost/**` matches no tracked file"] {
        assert!(
            faults.iter().any(|cause| cause.contains(text)),
            "{faults:?}"
        );
    }
}
