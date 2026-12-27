//! A failed run ends stored passes across build shapes.

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, target};
use std::fs;

/// The checks of the two packages, each on its own.
const BOTH: [&str; 2] = ["alpha.unit", "beta.unit"];

fn boundary(name: &str) -> String {
    format!(
        "language: rust\npaths: ['{name}/**']\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  unit:\n    case-limit: 30s\n"
    )
}

/// A committed workspace where only `beta` turns on `dep`'s `extra` feature, so `alpha`'s test
/// executable differs between its group build and its build alone.
fn workspace() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    sample.config(&[
        ("boundaries/alpha.yaml", &boundary("alpha")),
        ("boundaries/beta.yaml", &boundary("beta")),
    ]);
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    let crates = [
        (
            "dep",
            "[features]\nextra = []\n",
            "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n",
        ),
        (
            "alpha",
            "[dependencies]\ndep = { path = '../dep' }\n",
            "#[test]\nfn alpha() { let _ = dep::extra(); }\n",
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            "#[test]\nfn beta() { assert!(dep::extra()); }\n",
        ),
    ];
    write_workspace(root, &crates);
    generate_lockfile(root);
    commit(root, "group fixture");
    sample
}

/// A check looks for no pass of the group's build, though one stands over these very files. The
/// check's failure is over them too, so it ends that pass.
#[test]
fn a_red_check_ends_the_pass_of_the_group_build_it_did_not_look_up() {
    let project = workspace();
    let root = project.dir.path();
    let test = "#[test]\nfn alpha() {\n    let _ = dep::extra();\n    \
                assert!(!std::path::Path::new(\"FAIL\").exists());\n}\n";
    let fail = root.join(".git/fail");
    let test = test.replace("FAIL", fail.to_str().expect("a plain path"));
    fs::write(root.join("alpha/src/lib.rs"), test).unwrap();
    commit(root, "a test that can fail");
    let (exit, first) = run_targets(&project, &[], &BOTH, &[]);
    assert_eq!(exit, 0, "{first}");
    assert_eq!(target(&first, BOTH[0])["rust_build"], "group", "{first}");
    let run = |args: &[&str]| run_targets(&project, args, &BOTH[..1], &[]);
    crate::common::assert_reused(&run(&[]).1, &BOTH[..1]);
    fs::write(&fail, "").unwrap();
    let (exit, red) = run(&["--no-cache"]);
    assert_eq!(exit, 1, "{red}");
    fs::remove_file(&fail).unwrap();
    let (exit, after) = run(&[]);
    assert_eq!(exit, 0, "{after}");
    assert!(target(&after, BOTH[0])["reused"].is_null(), "{after}");
}
