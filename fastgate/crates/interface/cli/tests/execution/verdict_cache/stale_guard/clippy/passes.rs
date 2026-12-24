//! A Clippy unit whose last pass answers it, and the edits that must take that answer away.

use super::{clippy_workspace, commit_workspace, run_native_json_in, run_native_json_with};
use crate::common::{Sample, commit, git};
use serde_json::Value;
use std::fs;

/// A crate whose lints depend on a file it compiles in, on its build script and what that reads, on
/// `clippy.toml` and on a feature. Each edit in [`EDITS`] makes a check fail.
const MATHLIB: &str = r#"const WORDS: &str = include_str!("../words.txt");
const _: () = assert!(WORDS.len() == 4);
#[cfg(feature = "extra")]
pub fn extra(x: i32) -> i32 { x + 0 }
pub fn sum(a: i32, b: i32) -> i32 { a + b }
pub fn value() -> i32 { 3 }
"#;

const BUILD: &str = r#"fn main() {
    println!("cargo::rerun-if-changed=../shared.in");
    println!("cargo::rerun-if-changed=build.rs");
    assert_eq!(std::fs::read_to_string("../shared.in").unwrap(), "good\n");
}
"#;

/// Each file, what stands there while the check is green, and what makes it red.
const EDITS: [(&str, &str, &str); 6] = [
    ("mathlib/words.txt", "four", "fives"),
    (
        "mathlib/build.rs",
        BUILD,
        "fn main() { assert!(std::env::args().count() + 0 > 0); }\n",
    ),
    ("shared.in", "good\n", "bad\n"),
    (
        "clippy.toml",
        "too-many-arguments-threshold = 7\n",
        "too-many-arguments-threshold = 1\n",
    ),
    (
        "mathlib/Cargo.toml",
        "[package]\nname = \"mathlib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\nextra = []\n",
        "[package]\nname = \"mathlib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = [\"extra\"]\nextra = []\n",
    ),
    // The last, because `leaf` alone turns red.
    (
        "mathlib/src/lib.rs",
        MATHLIB,
        "pub fn value() -> u32 { 3 }\n",
    ),
];

fn workspace() -> Sample {
    let sample = clippy_workspace(MATHLIB, "pub fn check() -> i32 { mathlib::value() }\n");
    let root = sample.dir.path();
    for (file, good, _) in EDITS {
        fs::write(root.join(file), good).unwrap();
    }
    commit(root, "a green workspace");
    sample
}

/// The exit code of a check, its one unit, and what to show when a proof fails.
fn lint(sample: &Sample) -> (i32, Value, String) {
    lint_with(sample, &[])
}

fn lint_with(sample: &Sample, env: &[(&str, &str)]) -> (i32, Value, String) {
    let args = ["lint", "clippy", "--changed", "HEAD~1"];
    let (exit, doc) = run_native_json_with(sample, &args, env);
    let shown = format!("{} {}", doc["units"][0], doc["diagnostics"]);
    (exit, doc["units"][0].clone(), shown)
}

/// Checks twice, and the second time the last pass answers.
#[track_caller]
fn settled(sample: &Sample, env: &[(&str, &str)], why: &str) {
    let (exit, _, first) = lint_with(sample, env);
    assert_eq!(exit, 0, "{why}: {first}");
    let (exit, unit, shown) = lint_with(sample, env);
    assert_eq!(exit, 0, "{why}: {shown}");
    assert!(!unit["reused"].is_null(), "{why}: {shown} after {first}");
}

/// With a finding the build still came to its end, so the run graph knows all that it read. After an
/// error of the compiler nobody does, and the failure counts all the same.
#[test]
fn a_finding_is_a_result_for_the_run_graph_and_a_build_that_broke_off_is_none() {
    let sample = workspace();
    let source = sample.dir.path().join("mathlib/src/lib.rs");
    let why_after = |text: &str| {
        fs::write(&source, text).unwrap();
        let (exit, _, shown) = lint(&sample);
        assert_eq!(exit, 1, "{shown}");
        let (exit, unit, shown) = lint(&sample);
        assert_eq!(exit, 1, "{shown}");
        let graph = &unit["cache"]["graph"];
        assert_eq!(graph["result"], "both_run", "{shown}");
        graph["why"].as_str().unwrap_or_default().to_owned()
    };
    let finding =
        why_after(&MATHLIB.replace("b: i32) -> i32 { a + b }", "b: i32) -> i32 { a + b + 0 }"));
    assert_eq!(finding, "this work failed since its last green");
    let broke = why_after(&MATHLIB.replace("{ 3 }", "{ \"three\" }"));
    let unsaid = "this work failed, and its run could not say all that it rested on";
    assert_eq!(broke, unsaid);
}

#[test]
fn an_unchanged_clippy_unit_is_answered_by_its_last_pass() {
    let sample = workspace();
    let (exit, first, before) = lint(&sample);
    assert_eq!(exit, 0, "{before}");
    assert!(first["reused"].is_null(), "{before}");
    let (exit, second, shown) = lint(&sample);
    assert_eq!(exit, 0, "{shown}");
    assert!(
        second["reused"]["origin"].is_string(),
        "{shown} after {before}"
    );
    for key in ["status", "version", "files", "checked", "findings"] {
        assert_eq!(first[key], second[key], "{key}: {shown}");
    }
    // What a later look at the runs knows of both. A unit that found something names no file.
    let (made, found) = (&first["proof"], &second["proof"]);
    assert_eq!([&made["checked"], &found["checked"]], ["stored", "reused"]);
    for key in ["work", "evidence"] {
        assert!(made[key].is_string(), "{key}: {before}");
        assert_eq!(made[key], found[key], "{key}: {shown}");
    }
    let (file, _, bad) = EDITS[5];
    fs::write(sample.dir.path().join(file), bad).unwrap();
    let (exit, red, shown) = lint(&sample);
    assert_eq!(
        (exit, &red["proof"]["checked"]),
        (1, &"red".into()),
        "{shown}"
    );
    assert!(red["proof"]["work"].is_string() && red["proof"]["work"] != made["work"]);
    assert!(red["proof"]["evidence"].is_null(), "{shown}");
}

#[test]
fn an_edit_to_anything_the_build_read_takes_a_clippy_pass_away() {
    let sample = workspace();
    let root = sample.dir.path();
    let (exit, _, shown) = lint(&sample);
    assert_eq!(exit, 0, "{shown}");
    for (file, good, bad) in EDITS {
        let (_, unit, shown) = lint(&sample);
        assert!(!unit["reused"].is_null(), "before {file}: {shown}");
        fs::write(root.join(file), bad).unwrap();
        let (exit, _, shown) = lint(&sample);
        assert_eq!(exit, 1, "{file}: {shown}");
        fs::write(root.join(file), good).unwrap();
        let (exit, _, shown) = lint(&sample);
        assert_eq!(exit, 0, "{file} restored: {shown}");
    }
}

/// A build script that fails unless `check` holds, and says what it reads.
fn script(says: &str, check: &str) -> String {
    format!("fn main() {{\n    println!(\"cargo::{says}\");\n    assert!({check});\n}}\n")
}

#[test]
fn an_ignored_file_and_a_variable_that_the_build_reads_count_too() {
    let sample = workspace();
    let root = sample.dir.path();
    fs::write(root.join(".gitignore"), "/target\n/local.in\n").unwrap();
    fs::write(root.join("local.in"), "good\n").unwrap();
    let reads = "std::fs::read_to_string(\"../local.in\").unwrap() == \"good\\n\"";
    let build = script("rerun-if-changed=../local.in", reads);
    fs::write(root.join("mathlib/build.rs"), build).unwrap();
    commit(root, "the build reads an ignored file");
    settled(&sample, &[], "an ignored file");
    fs::write(root.join("local.in"), "bad!\n").unwrap();
    let (exit, _, shown) = lint(&sample);
    assert_eq!(exit, 1, "{shown}");

    let reads = "std::env::var_os(\"FLAVOUR\").is_none()";
    let build = script("rerun-if-env-changed=FLAVOUR", reads);
    fs::write(root.join("mathlib/build.rs"), build).unwrap();
    commit(root, "the build reads a variable");
    settled(&sample, &[], "a variable");
    let (exit, _, shown) = lint_with(&sample, &[("FLAVOUR", "sour")]);
    assert_eq!(exit, 1, "{shown}");
}

/// Cargo's answer about a workspace leaves out a local package that is no member of it.
#[test]
fn a_local_package_outside_the_workspace_counts_wherever_it_lies() {
    let away = tempfile::tempdir().unwrap();
    for inside in [true, false] {
        let sample = workspace();
        let root = sample.dir.path();
        let folder = match inside {
            true => root.join("vendor/extra"),
            false => away.path().join("extra"),
        };
        let source = folder.join("src/lib.rs");
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(&source, "pub fn value() -> i32 { 3 }\n").unwrap();
        let manifest = "[package]\nname = 'extra'\nversion = '0.1.0'\nedition = '2024'\n";
        fs::write(folder.join("Cargo.toml"), manifest).unwrap();
        let leaf = fs::read_to_string(root.join("leaf/Cargo.toml")).unwrap();
        let leaf = format!("{leaf}extra = {{ path = {folder:?} }}\n");
        fs::write(root.join("leaf/Cargo.toml"), leaf).unwrap();
        let uses = "pub fn check() -> i32 { mathlib::value() + extra::value() }\n";
        fs::write(root.join("leaf/src/lib.rs"), uses).unwrap();
        let members = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            format!("{members}exclude = ['vendor']\n"),
        )
        .unwrap();
        commit_workspace(root);
        settled(&sample, &[], "a package outside the workspace");
        fs::write(&source, "pub fn value() -> u32 { 3 }\n").unwrap();
        let (exit, _, shown) = lint(&sample);
        assert_eq!(exit, 1, "in the checkout: {inside}: {shown}");
    }
}

/// Rust writes such a module as `mathlib/../shared.rs`.
#[test]
fn a_module_that_a_build_script_takes_from_outside_its_package_counts() {
    let sample = workspace();
    let root = sample.dir.path();
    fs::write(root.join("shared.rs"), "pub const GOOD: bool = true;\n").unwrap();
    let build = "#[path = \"../shared.rs\"]\nmod shared;\nfn main() {\n    \
                 println!(\"cargo::rerun-if-changed=build.rs\");\n    \
                 if !shared::GOOD {\n        std::process::exit(1);\n    }\n}\n";
    fs::write(root.join("mathlib/build.rs"), build).unwrap();
    commit(root, "the build script shares a module");
    settled(&sample, &[], "a shared module");
    fs::write(root.join("shared.rs"), "pub const GOOD: bool = false;\n").unwrap();
    let (exit, _, shown) = lint(&sample);
    assert_eq!(exit, 1, "{shown}");
}

#[test]
fn a_pass_answers_in_another_worktree_until_a_file_there_differs() {
    let sample = workspace();
    // The sample keeps its own settings there, which no other worktree has.
    fs::remove_dir_all(sample.dir.path().join(".fastgate-settings")).unwrap();
    settled(&sample, &[], "the first worktree");
    let beside = tempfile::tempdir().unwrap();
    let tree = beside.path().join("linked");
    let path = tree.to_str().unwrap();
    git(
        sample.dir.path(),
        &["worktree", "add", "-q", "--detach", path],
    );
    let args = ["lint", "clippy", "--changed", "HEAD~1"];
    let (exit, doc) = run_native_json_in(&sample, &tree, &args, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(!doc["units"][0]["reused"].is_null(), "{doc}");
    fs::write(tree.join("shared.in"), "bad\n").unwrap();
    let (exit, doc) = run_native_json_in(&sample, &tree, &args, &[]);
    assert_eq!(exit, 1, "{doc}");
}

#[test]
fn a_fresh_check_can_be_asked_for() {
    let sample = workspace();
    settled(&sample, &[], "a pass");
    let args = ["lint", "clippy", "--changed", "HEAD~1", "--no-cache"];
    let (exit, doc) = run_native_json_with(&sample, &args, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(doc["units"][0]["reused"].is_null(), "{doc}");
}

/// Cargo takes the lints, versions and features that a package inherits from the workspace the
/// package belongs to, which can be another one than the project's.
#[test]
fn the_workspace_of_a_package_outside_the_checkout_counts() {
    let away = tempfile::tempdir().unwrap();
    let sample = workspace();
    let root = sample.dir.path();
    let folder = away.path().join("extra");
    fs::create_dir_all(folder.join("src")).unwrap();
    fs::write(
        folder.join("src/lib.rs"),
        "fn unused() {}\npub fn value() -> i32 { 3 }\n",
    )
    .unwrap();
    let manifest = "[package]\nname = 'extra'\nversion = '0.1.0'\nedition = '2024'\n\
                    [lints]\nworkspace = true\n";
    fs::write(folder.join("Cargo.toml"), manifest).unwrap();
    let outer = |level: &str| {
        let text = format!(
            "[workspace]\nmembers = ['extra']\nresolver = '3'\n\
             [workspace.lints.rust]\ndead_code = '{level}'\n"
        );
        fs::write(away.path().join("Cargo.toml"), text).unwrap();
    };
    outer("allow");
    let leaf = fs::read_to_string(root.join("leaf/Cargo.toml")).unwrap();
    let leaf = format!("{leaf}extra = {{ path = {folder:?} }}\n");
    fs::write(root.join("leaf/Cargo.toml"), leaf).unwrap();
    let uses = "pub fn check() -> i32 { mathlib::value() + extra::value() }\n";
    fs::write(root.join("leaf/src/lib.rs"), uses).unwrap();
    commit_workspace(root);
    settled(&sample, &[], "a package of another workspace");
    outer("deny");
    let (exit, _, shown) = lint(&sample);
    assert_eq!(exit, 1, "{shown}");
}

/// The typecheck rung takes the lint rung's pass, so what the build read must still stand when
/// the rung's own commands have ended. Git names neither file.
#[test]
fn a_file_of_the_build_that_moves_during_the_typecheck_rung_withdraws_the_lent_pass() {
    a_command_unit_that_moves_a_file_of_the_build_withdraws_the_lent_pass("typecheck", 3);
}

#[test]
fn a_file_of_the_build_that_moves_after_the_lint_look_withdraws_the_lent_pass() {
    // The lint rung's command unit runs after its look, so the typecheck rung's own Clippy checks
    // the build again, and the build fails on the moved file.
    a_command_unit_that_moves_a_file_of_the_build_withdraws_the_lent_pass("lint", 1);
}

/// The typecheck rung never passes over a file that a command unit of `rung` moved: it stops on
/// the moved evidence (exit 3) or checks the build again, which fails on the file (exit 1).
fn a_command_unit_that_moves_a_file_of_the_build_withdraws_the_lent_pass(
    rung: &str,
    expected: i32,
) {
    let away = tempfile::tempdir().unwrap();
    let sample = workspace();
    let root = sample.dir.path();
    let outside = away.path().join("outside.in");
    fs::write(root.join(".gitignore"), "/target\n/local.in\n/move.sh\n").unwrap();
    let command = format!(
        "\n[target.moves]\nrunner = 'command'\nrung = '{rung}'\n\
         command = ['sh', 'move.sh']\ncache-inputs = 'never'\nboundary = 'sources'\n"
    );
    let config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
    crate::common::write_test_project(root.join("fastgate.toml"), format!("{config}{command}"))
        .unwrap();
    for file in [root.join("local.in"), outside] {
        fs::write(&file, "good\n").unwrap();
        fs::write(root.join("move.sh"), "true\n").unwrap();
        let reads = format!("std::fs::read_to_string({file:?}).unwrap() == \"good\\n\"");
        let build = script(&format!("rerun-if-changed={}", file.display()), &reads);
        fs::write(root.join("mathlib/build.rs"), build).unwrap();
        commit(root, "the build reads a file that Git does not name");
        let args = ["gate", "--all"];
        let (exit, doc) = run_native_json_with(&sample, &args, &[]);
        assert_eq!(exit, 0, "{doc:#}");
        fs::write(root.join("move.sh"), format!("echo bad > {file:?}\n")).unwrap();
        let (code, doc) = run_native_json_with(&sample, &args, &[]);
        let lent = &doc["rungs"][0]["details"]["units"][0]["reused"];
        assert!(!lent.is_null(), "{doc:#}");
        assert_eq!(code, expected, "{file:?}: {doc:#}");
        let status = if expected == 3 {
            "could-not-run"
        } else {
            "failed"
        };
        assert_eq!(doc["rungs"][1]["status"], status, "{doc:#}");
    }
}
