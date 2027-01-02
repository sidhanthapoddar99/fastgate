//! A project named through a linked folder is the project in the folder the link leads to: it
//! runs, keeps its pass and runs again after an edit, as it does when named by its own folder.

use crate::common::{Sample, assert_reused, commit, document, fixture, target};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;

const LIB: &str = "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
                   case-limit: 30s\ntest: { unit: { programs: [lib] } }\n";
const SOURCE: &str =
    "pub fn value() -> i32 { 3 }\n#[test]\nfn three() { assert_eq!(value(), 3); }\n";

/// A committed Rust package with one test.
fn rust_project() -> Sample {
    let sample = Sample::with_config(&[("boundaries/lib.yaml", LIB)]);
    let dir = sample.dir.path();
    fs::create_dir(dir.join("src")).expect("source folder");
    let manifest = "[package]\nname = 'linked'\nversion = '0.1.0'\nedition = '2024'\n";
    fs::write(dir.join("Cargo.toml"), manifest).expect("manifest");
    fs::write(dir.join("src/lib.rs"), SOURCE).expect("source");
    fs::write(dir.join(".gitignore"), "/target\n").expect("ignore Cargo outputs");
    fixture::lock(dir, "linked");
    commit(dir, "a Rust package");
    sample
}

#[test]
fn a_rust_project_named_through_a_linked_folder_runs_and_keeps_its_pass() {
    let sample = rust_project();
    let away = tempfile::tempdir().expect("a folder to start from");
    let link = away.path().join("linked");
    symlink(sample.dir.path(), &link).expect("link");
    let config = link.join(".fastgate/fastgate.yaml");
    let args = [
        "run",
        "--only",
        "tests",
        "--json",
        "--config",
        config.to_str().expect("UTF-8"),
    ];
    // The sample's own queue and scratch on every run, because the pass keys their variables.
    let run = || -> Value {
        let mut command = sample.kept_command();
        command.current_dir(away.path()).args(args);
        let (doc, exit) = document(&command.output().expect("the binary runs"));
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(target(&doc, "lib.unit")["status"], "passed", "{doc}");
        doc
    };
    let first = run();
    let resolved = fs::canonicalize(sample.dir.path()).expect("resolves");
    assert_eq!(first["root"], resolved.to_str().expect("UTF-8"), "{first}");
    assert_reused(&run(), &["lib.unit"]);
    sample.write("src/lib.rs", &SOURCE.replace("{ 3 }", "{ 1 + 2 }"));
    let edited = run();
    assert!(target(&edited, "lib.unit")["reused"].is_null(), "{edited}");
    assert_reused(&run(), &["lib.unit"]);
}
