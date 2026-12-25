//! Programs in Cargo's build folder: the audit leaves out what Cargo keeps there for itself, and
//! names a program that a test starts when nothing stands for it in the key.

use super::{audit, run_target};
use crate::common::{Sample, commit, conforms, host_rustup_home};
use serde_json::Value;
use std::path::Path;

const E2E: &str = ".fastgate/boundaries/e2e.yaml";
const PROGRAM: &str = "reads: [\"target/debug/app\"]";

/// The boundary of the package `name`. Its check `unit` is a group of Rust tests, and `by-hand` calls
/// Cargo.
fn boundary(name: &str, paths: &str) -> String {
    format!(
        "language: rust\npaths: [{paths}]\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  unit:\n    packages: [{name}]\n    reads: []\n\
         custom:\n  by-hand:\n    type: test\n    \
         run: [cargo, test, -q, --offline, -p, {name}]\n    reads: []\n"
    )
}

/// Cargo's workspace of `app`, whose own test starts its program, and `e2e`, whose test starts the
/// same program by its path. `e2e` is the paths of the boundary of the second one.
fn workspace(e2e: &str) -> Sample {
    let (app, e2e) = (boundary("app", "'app/**'"), boundary("e2e", e2e));
    let s = Sample::with_config(&[("boundaries/app.yaml", &app), ("boundaries/e2e.yaml", &e2e)]);
    for name in ["app", "e2e"] {
        s.write(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n"),
        );
        s.write(&format!("{name}/src/lib.rs"), "");
    }
    s.write(
        "Cargo.toml",
        "[workspace]\nmembers=['app','e2e']\nresolver='3'\n",
    );
    let package = |name| format!("\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    let lock = format!("version = 4\n{}{}", package("app"), package("e2e"));
    s.write("Cargo.lock", &lock);
    s.write(
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1\"\n",
    );
    s.write("app/src/main.rs", "fn main() {}\n");
    let test = |path: &str| {
        format!(
            "#[test]\nfn starts() {{\n    let app = std::process::Command::new({path}).status();\n    \
             assert!(app.unwrap().success());\n}}\n"
        )
    };
    s.write("app/tests/own.rs", &test("env!(\"CARGO_BIN_EXE_app\")"));
    s.write(
        "e2e/tests/other.rs",
        &test("concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../target/debug/app\")"),
    );
    s.write(".gitignore", "/target/\n");
    commit(s.dir.path(), "a program and a test beside it");
    // Everything is built, so each audit sees only what a run without a change opens.
    cargo(&s, &["test", "-q", "--offline", "--workspace"]);
    s
}

fn cargo(s: &Sample, args: &[&str]) {
    let mut cargo = s.command_of(Path::new("cargo"));
    let out = cargo.env("RUSTUP_HOME", host_rustup_home()).args(args);
    let out = out.output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
}

/// What the audit of `target` says of the program, and the text of the command.
fn program(s: &Sample, target: &str) -> (Value, String) {
    let (doc, exit) = audit(s, target);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["reads"]["run"]["status"], "passed", "{doc}");
    conforms(s, &["check"], &doc);
    let files = doc["reads"]["files"].as_array().unwrap();
    let programs: Vec<&Value> = files.iter().filter(|f| f["program"] == true).collect();
    assert!(programs.len() < 2, "{doc}");
    let found = programs.first().map_or(Value::Null, |f| f["path"].clone());
    let out = s
        .kept_command()
        .args(["check", "--reads", target])
        .output()
        .unwrap();
    (found, String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn the_program_of_another_package_is_named_and_no_file_that_cargo_keeps_for_itself() {
    let s = workspace("'e2e/**'");
    let (found, text) = program(&s, "e2e.unit");
    assert_eq!(found, "target/debug/app", "{text}");
    let says = "`e2e.unit` opened the program `target/debug/app`, and nothing counts it: after a new \
                build of the program, the old pass still answers. The `reads` below count it";
    assert!(text.contains(says), "{text}");
    let line = format!("test:\n  unit:\n    {PROGRAM}");
    assert!(text.contains(&line), "{text}");
    // The program is all there is to say, also of the files that Cargo locks and looks up.
    assert_eq!(text.matches("target/").count(), 3, "{text}");
    // Its own program counts through its sources, which each audit reads.
    for own in ["app.unit", "app.by-hand"] {
        let (found, text) = program(&s, own);
        assert_eq!(found, Value::Null, "{own}: {text}");
        assert!(!text.contains("target/"), "{own}: {text}");
    }
    // The command's key counts every program in the folder.
    let (found, text) = program(&s, "e2e.by-hand");
    assert_eq!(found, Value::Null, "{text}");
    assert!(!text.contains("target/"), "{text}");
}

/// The key counts the sources of the program, but the build of `e2e` never makes it. So a new
/// build of it by another check would leave the pass as it is.
#[test]
fn a_program_that_the_checks_own_build_does_not_make_is_named_in_a_wide_boundary_too() {
    let s = workspace("'**'");
    let (found, text) = program(&s, "e2e.unit");
    assert_eq!(found, "target/debug/app", "{text}");
    let line = format!("test:\n  unit:\n    {PROGRAM}");
    assert!(text.contains(&line), "{text}");
}

/// The content of what the recipe makes counts, so a new program runs the check again.
#[test]
fn a_program_that_a_recipe_builds_is_not_named() {
    let s = workspace("'e2e/**'");
    let recipe = "run: [cargo, build, -q, --offline, -p, app]\nreads: ['app/**']\n\
                  writes: [target/debug/app]\n";
    s.write(".fastgate/recipes/build-app.yaml", recipe);
    let unit = "    packages: [e2e]\n";
    adds(&s, unit, &format!("{unit}    recipes: [build-app]\n"));
    commit(s.dir.path(), "a recipe builds the program");
    let (found, text) = program(&s, "e2e.unit");
    assert_eq!(found, Value::Null, "{text}");
    assert!(!text.contains("target/"), "{text}");
}

/// Writes `new` in the place of `old` in the boundary `e2e`.
#[track_caller]
fn adds(s: &Sample, old: &str, new: &str) {
    let held = std::fs::read_to_string(s.dir.path().join(E2E)).unwrap();
    assert_eq!(held.matches(old).count(), 1, "{old}: {held}");
    s.write(E2E, &held.replace(old, new));
}

/// The printed line does what it says for `target`, which starts the program. `before` is what
/// stands above the line.
fn the_line_counts(s: &Sample, target: &str, before: &str) {
    run_target(s, target, "fresh");
    let build = |code: &str| {
        let text = format!("fn main() {{ std::process::exit({code}) }}\n");
        s.write("app/src/main.rs", &text);
        cargo(s, &["build", "-q", "--offline"]);
    };
    build("1 - 1");
    run_target(s, target, "reused");
    let line = format!("{before}\n    {PROGRAM}");
    adds(s, &format!("{before}\n    reads: []"), &line);
    commit(s.dir.path(), "the printed line");
    run_target(s, target, "fresh");
    run_target(s, target, "reused");
    assert_eq!(program(s, target).0, Value::Null, "it counts now");
    build("2 - 2");
    run_target(s, target, "fresh");
}

#[test]
fn the_line_makes_a_new_build_of_the_program_run_the_check_again() {
    the_line_counts(&workspace("'e2e/**'"), "e2e.unit", "packages: [e2e]");
}

/// The advised line `/target/` takes the program out of the key of a command that calls Cargo.
#[test]
fn a_program_that_fastignore_leaves_out_is_named_for_every_runner() {
    let s = workspace("'e2e/**'");
    s.write(".fastignore", "/target/\n");
    commit(s.dir.path(), "no program of the folder counts");
    for (target, table) in [
        ("e2e.unit", "test:\n  unit:"),
        ("e2e.by-hand", "custom:\n  by-hand:"),
    ] {
        let (found, text) = program(&s, target);
        assert_eq!(found, "target/debug/app", "{text}");
        let line = format!("{table}\n    reads: [");
        assert!(text.contains(&line), "{text}");
        // One sentence, one row and one line: nothing else of the folder is looked at.
        assert_eq!(text.matches("target/").count(), 3, "{text}");
    }
    for own in ["app.unit", "app.by-hand"] {
        let (found, text) = program(&s, own);
        assert_eq!(found, Value::Null, "{own}: {text}");
        assert!(!text.contains("target/"), "{own}: {text}");
    }
    the_line_counts(&s, "e2e.by-hand", "-p, e2e]");
}
