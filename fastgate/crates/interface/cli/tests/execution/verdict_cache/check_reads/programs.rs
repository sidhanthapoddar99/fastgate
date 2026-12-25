//! Programs in Cargo's build folder: the audit leaves out what Cargo keeps there for itself, and
//! names a program that a test starts when nothing stands for it in the key.

use super::{audit, run_target};
use crate::common::{Sample, commit, conforms, host_rustup_home, write_project};
use serde_json::Value;
use std::path::Path;

/// Cargo's workspace of `app`, whose own test starts its program, and `e2e`, whose test starts the
/// same program by its path. Each has a target of the Rust runner and one that calls Cargo.
/// `e2e` is the paths of the boundary of the second one.
fn workspace(e2e: &str) -> Sample {
    let s = Sample::new();
    let mut text = String::new();
    for (name, paths) in [("app", "'app/**'"), ("e2e", e2e)] {
        text.push_str(&format!(
            "[boundary.b-{name}]\npaths=[{paths}]\n\
             [target.{name}]\nboundary='b-{name}'\nrunner='rust'\npackages=['{name}']\n\
             [target.{name}-by-hand]\nboundary='b-{name}'\nrunner='command'\n\
             command=['cargo','test','-q','--offline','-p','{name}']\n"
        ));
        s.write(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n"),
        );
        s.write(&format!("{name}/src/lib.rs"), "");
    }
    write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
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
    let (found, text) = program(&s, "e2e");
    assert_eq!(found, "target/debug/app", "{text}");
    let says = "`e2e` opened the program `target/debug/app`, and nothing counts it: after a new \
                build of the program, the old pass still answers. The `reads` below count it";
    assert!(text.contains(says), "{text}");
    assert!(
        text.contains("[target.e2e]\nreads = [\"target/debug/app\"]"),
        "{text}"
    );
    // The program is all there is to say, also of the files that Cargo locks and looks up.
    assert_eq!(text.matches("target/").count(), 3, "{text}");
    // Its own program counts through its sources, which each audit reads.
    for own in ["app", "app-by-hand"] {
        let (found, text) = program(&s, own);
        assert_eq!(found, Value::Null, "{own}: {text}");
        assert!(!text.contains("target/"), "{own}: {text}");
    }
    // The command's key counts every program in the folder.
    let (found, text) = program(&s, "e2e-by-hand");
    assert_eq!(found, Value::Null, "{text}");
    assert!(!text.contains("target/"), "{text}");
}

/// The key counts the sources of the program, but the build of `e2e` never makes it. So a new
/// build of it by another target would leave the pass as it is.
#[test]
fn a_program_that_the_targets_own_build_does_not_make_is_named_in_a_wide_boundary_too() {
    let s = workspace("'**'");
    let (found, text) = program(&s, "e2e");
    assert_eq!(found, "target/debug/app", "{text}");
    // Not `include`, which would count it for every target of the boundary.
    assert!(
        text.contains("[target.e2e]\nreads = [\"target/debug/app\"]"),
        "{text}"
    );
}

/// The recipe's reads are part of the key, so a change of the program's sources runs the target again.
#[test]
fn a_program_that_a_step_builds_from_files_that_count_is_not_named() {
    let s = workspace("'e2e/**'");
    let root = s.dir.path();
    let _ = std::fs::remove_file(root.join("fastgate.toml"));
    let _ = std::fs::remove_dir_all(root.join(".fastgate"));
    s.write(".fastgate/fastgate.yaml", "");
    s.write(
        ".fastgate/recipes/build-app.yaml",
        "run: [cargo, build, -q, --offline, -p, app]\nreads: ['app/**']\nwrites: [target/debug/app]\n",
    );
    s.write(
        ".fastgate/boundaries/b-app.yaml",
        "paths: ['app/**']\nlanguage: rust\ntest:\n  app:\n    packages: [app]\n",
    );
    s.write(
        ".fastgate/boundaries/b-e2e.yaml",
        "paths: ['e2e/**']\nlanguage: rust\ntest:\n  e2e:\n    packages: [e2e]\n    recipes: [build-app]\n",
    );
    commit(root, "a recipe builds the program");
    let (found, text) = program(&s, "b-e2e.e2e");
    assert_eq!(found, Value::Null, "{text}");
    assert!(!text.contains("target/"), "{text}");
}

/// The printed line does what it says for `target`, which starts the program.
fn the_line_counts(s: &Sample, target: &str) {
    run_target(s, target, "fresh");
    let build = |code: &str| {
        let text = format!("fn main() {{ std::process::exit({code}) }}\n");
        s.write("app/src/main.rs", &text);
        cargo(s, &["build", "-q", "--offline"]);
    };
    build("1 - 1");
    run_target(s, target, "reused");
    let file = ".fastgate/boundaries/b-e2e.toml";
    let held = std::fs::read_to_string(s.dir.path().join(file)).unwrap();
    let table = format!("[target.{target}]\n");
    let line = format!("{table}reads = [\"target/debug/app\"]\n");
    s.write(file, &held.replace(&table, &line));
    commit(s.dir.path(), "the printed line");
    run_target(s, target, "fresh");
    run_target(s, target, "reused");
    assert_eq!(program(s, target).0, Value::Null, "it counts now");
    build("2 - 2");
    run_target(s, target, "fresh");
}

#[test]
fn the_line_makes_a_new_build_of_the_program_run_the_target_again() {
    the_line_counts(&workspace("'e2e/**'"), "e2e");
}

/// The advised line `/target/` takes the program out of the key of a command that calls Cargo.
#[test]
fn a_program_that_fastignore_leaves_out_is_named_for_every_runner() {
    let s = workspace("'e2e/**'");
    s.write(".fastignore", "/target/\n");
    commit(s.dir.path(), "no program of the folder counts");
    for target in ["e2e", "e2e-by-hand"] {
        let (found, text) = program(&s, target);
        assert_eq!(found, "target/debug/app", "{text}");
        let line = format!("[target.{target}]\nreads = [");
        assert!(text.contains(&line), "{text}");
        // One sentence, one row and one line: nothing else of the folder is looked at.
        assert_eq!(text.matches("target/").count(), 3, "{text}");
    }
    for own in ["app", "app-by-hand"] {
        let (found, text) = program(&s, own);
        assert_eq!(found, Value::Null, "{own}: {text}");
        assert!(!text.contains("target/"), "{own}: {text}");
    }
    the_line_counts(&s, "e2e-by-hand");
}
