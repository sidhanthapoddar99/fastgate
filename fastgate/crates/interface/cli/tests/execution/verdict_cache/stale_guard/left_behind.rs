//! Permanent proofs that no unit stays on an old build when only its dependency is built again: by
//! another run during the call, under a name of the dependent's own, or through a build script.

use super::{FAILING_LIB, PASSING_LIB, commit_workspace, workspace, write_with_restored_mtime};
use crate::common::cargo::{write_crate, write_workspace};
use crate::common::{Sample, document, fixture, target, write};
use crate::execution::verdict_cache::rust::run_targets;
use serde_json::Value;
use std::fs;
use std::time::Duration;

/// Another run builds a stale library again and records it, after Cargo judged it here and before
/// the guard reads what Cargo said. That record vouches for the new library only: the tests of this
/// call were built from the old one, so Cargo runs once more.
#[test]
fn record_that_another_run_wrote_during_the_call_does_not_vouch_for_it() {
    let uses_mathlib = "[dependencies]\nmathlib = { path = '../mathlib' }\n";
    let documented = "/// ```\n/// assert_eq!(mathlib::value(), 3);\n/// ```\npub fn w() {}\n";
    let tested = "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n";
    let targets: String = [("docs", "doc"), ("leaf", "lib"), ("peer", "lib")]
        .map(|(name, kind)| {
            format!(
                "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\n{kind} = true\n\
                 parallel = false\nbudget = '60s'\ncache-inputs = 'declared'\n"
            )
        })
        .concat();
    // A run of one target takes every free thread, and the other run needs one of them.
    let quick = "[target.quick]\nrunner = 'command'\ncommand = ['true']\n";
    let config = format!("{targets}{quick}");
    for name in ["docs", "leaf"] {
        let project = Sample::new();
        let root = project.dir.path();
        write(root, ".gitignore", "/target\n");
        crate::common::write_project(root.join("fastgate.toml"), &config).unwrap();
        let crates = [
            ("mathlib", "", PASSING_LIB),
            ("docs", uses_mathlib, documented),
            ("leaf", uses_mathlib, tested),
            ("peer", uses_mathlib, "#[test]\nfn runs() {}\n"),
        ];
        write_workspace(root, &crates);
        commit_workspace(root);
        let (exit, report) = run_targets(&project, &["--no-cache"], &[name, "peer"], &[]);
        assert_eq!(exit, 0, "{report}");

        // Cargo's first call here keeps its output back until the other run is done.
        let tools = tempfile::tempdir().expect("tools");
        let at = |file: &str| tools.path().join(file);
        let hold = format!(
            r#"
if [ "$1" = test ]; then
    cd_to="$PWD"; cd '{tools}'
    echo call >> calls
    if [ ! -e judged ]; then
        (cd "$cd_to" && "$real" "$@") > out 2> err; code=$?
        touch judged
        tries=0
        while [ ! -e go ] && [ $tries -lt 1200 ]; do sleep 0.05; tries=$((tries + 1)); done
        cat out; cat err >&2
        exit $code
    fi
    cd "$cd_to"
fi
"#,
            tools = tools.path().display()
        );
        let path = fixture::cargo_shim(tools.path(), &hold);
        write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
        let held = project
            .kept_command()
            .args(["run", "--json", name, "quick"])
            .env("PATH", path)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("the held run starts");
        let begun = std::time::Instant::now();
        while !at("judged").exists() {
            assert!(begun.elapsed() < Duration::from_secs(60), "Cargo never ran");
            std::thread::sleep(Duration::from_millis(20));
        }
        let (exit, report) = run_targets(&project, &["--no-cache"], &["peer"], &[]);
        assert_eq!(exit, 0, "{report}");
        fs::write(at("go"), "").expect("go");
        let (report, exit) = document(&held.wait_with_output().expect("the held run ends"));
        assert_eq!(exit, 1, "{name} ran on the old library: {report}");
        let retried = &target(&report, name)["stale_build_guard"]["retried"];
        assert_eq!(*retried, Value::Bool(true), "{report}");
        let calls = fs::read_to_string(at("calls")).expect("calls");
        assert_eq!(calls.lines().count(), 2, "{name} cost more than one rerun");

        // No pass was kept, and the next run has nothing to build again.
        let (exit, report) = run_targets(&project, &[], &[name], &[]);
        assert_eq!(exit, 1, "{report}");
        assert!(target(&report, name).get("stale_build_guard").is_none());
    }
}

/// A build script whose watched files change gives its library another hash while Cargo builds it,
/// so only its name ties a dependent to it, and a dependent may have given it a name of its own.
#[test]
fn library_that_its_dependent_renames_is_never_left_behind() {
    let build_rs = r#"
fn main() {
    let list = std::fs::read_to_string("list.txt").unwrap();
    let mut lines = list.lines();
    println!("cargo:rustc-env=VALUE={}", lines.next().unwrap());
    println!("cargo:rerun-if-changed=list.txt");
    println!("cargo:rerun-if-changed={}", lines.next().unwrap());
}
"#;
    let mathlib =
        |n: u32| format!("pub fn value() -> (&'static str, u32) {{ (env!(\"VALUE\"), {n}) }}\n");
    let uses = [
        "[dependencies]\nmy-math = { package = 'mathlib', path = '../mathlib' }\n",
        "[target.'cfg(unix)'.dev-dependencies]\nmy-math = { package = 'mathlib', path = '../mathlib' }\n",
        "[dependencies]\nmy-math.workspace = true\n",
    ];
    for dependency in uses {
        let project = workspace();
        let root = project.dir.path();
        write(root, "mathlib/build.rs", build_rs);
        write(root, "mathlib/list.txt", "3\none.txt\n");
        write(root, "mathlib/one.txt", "");
        write(root, "mathlib/two.txt", "");
        write(root, "mathlib/src/lib.rs", &mathlib(3));
        let leaf = "#[test]\nfn witness() { assert_eq!(my_math::value(), (\"3\", 3)); }\n";
        write_crate(root, "leaf", dependency, leaf);
        let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("the workspace");
        let shared =
            "[workspace.dependencies]\nmy-math = { package = 'mathlib', path = 'mathlib' }\n";
        write(root, "Cargo.toml", &format!("{manifest}\n{shared}"));
        commit_workspace(root);
        let (exit, report) = run_targets(&project, &[], &["leaf"], &[]);
        assert_eq!(exit, 0, "{report}");

        write_with_restored_mtime(&root.join("mathlib/list.txt"), "4\ntwo.txt\n");
        write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), &mathlib(4));
        for _ in 0..2 {
            let (exit, report) = run_targets(&project, &[], &["leaf"], &[]);
            assert_eq!(exit, 1, "{dependency}: {report}");
        }
    }
}

/// A build script reads what the script of a package with `links` printed. When that package and
/// the reader's own library are all built again, only the reader's script is left behind.
#[test]
fn build_script_that_reads_another_scripts_output_is_never_left_behind() {
    let prints = r#"
fn main() {
    let list = std::fs::read_to_string("list.txt").unwrap();
    let mut lines = list.lines();
    println!("cargo::metadata=value={}", lines.next().unwrap());
    println!("cargo::rerun-if-changed=list.txt");
    println!("cargo::rerun-if-changed={}", lines.next().unwrap());
}
"#;
    let reads = r#"
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-env=GOT={}", std::env::var("DEP_MATH_VALUE").unwrap());
}
"#;
    let leaf = "#[test]\nfn witness() { mathlib::value(); assert_eq!(env!(\"GOT\"), \"3\"); }\n";
    let project = workspace();
    let root = project.dir.path();
    let manifest = fs::read_to_string(root.join("mathlib/Cargo.toml")).expect("the manifest");
    let linked = manifest.replacen("[package]", "[package]\nlinks = 'math'", 1);
    for (path, text) in [
        ("mathlib/Cargo.toml", linked.as_str()),
        ("mathlib/build.rs", prints),
        ("mathlib/list.txt", "3\none.txt\n"),
        ("mathlib/one.txt", ""),
        ("mathlib/two.txt", ""),
        ("leaf/build.rs", reads),
        ("leaf/src/lib.rs", leaf),
    ] {
        write(root, path, text);
    }
    commit_workspace(root);
    let (exit, report) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(exit, 0, "{report}");

    write_with_restored_mtime(&root.join("mathlib/list.txt"), "4\ntwo.txt\n");
    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
    write_with_restored_mtime(&root.join("leaf/src/lib.rs"), &format!("{leaf}// edited\n"));
    for _ in 0..2 {
        let (exit, report) = run_targets(&project, &[], &["leaf"], &[]);
        assert_eq!(exit, 1, "{report}");
    }
}
