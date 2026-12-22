//! The compiler a Rust target builds with is the one Cargo gets, which the shell can choose over the
//! project's toolchain file. Clippy always runs from the file's.

use super::shared::{LINT, RUST, TESTS, outside_checked, workspace};
use super::{host_rustup_home, run_native_json_in};
use crate::common::{self, RUN_MEMORY, Sample};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

const OTHER: &str = "1.99.9";

/// A rustup home with the sample's pinned toolchain and one named `other`, the same compiler under
/// another release.
fn two_toolchains() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let host = Path::new(&host_rustup_home()).to_owned();
    let pinned = fs::read_dir(host.join("toolchains"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("1.100.1-")
        })
        .expect("the pinned toolchain is installed");
    let toolchains = home.path().join("toolchains");
    let bin = toolchains.join("other/bin");
    fs::create_dir_all(&bin).unwrap();
    symlink(&pinned, toolchains.join(pinned.file_name().unwrap())).unwrap();
    symlink(pinned.join("lib"), toolchains.join("other/lib")).unwrap();
    for program in ["cargo", "rustdoc"] {
        symlink(pinned.join("bin").join(program), bin.join(program)).unwrap();
    }
    let real = pinned.join("bin/rustc");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = -vV ]; then '{real}' -vV | sed 's/1\\.100\\.1/{OTHER}/'; else exec '{real}' \"$@\"; fi\n",
        real = real.display()
    );
    fs::write(bin.join("rustc"), script).unwrap();
    fs::set_permissions(bin.join("rustc"), fs::Permissions::from_mode(0o755)).unwrap();
    home
}

/// Runs fastgate in a shell that chose the toolchain `other`.
fn run(sample: &Sample, rustup: &Path, args: &[&str]) -> (i32, Value) {
    let given = [
        RUN_MEMORY,
        ("RUSTUP_HOME", rustup.to_str().unwrap()),
        ("RUSTUP_TOOLCHAIN", "other"),
    ];
    run_native_json_in(sample, sample.dir.path(), args, &given)
}

/// What the document says of a compiler that is not the pinned one.
fn told(doc: &Value) -> Vec<&str> {
    let all = doc["diagnostics"].as_array().unwrap().iter();
    let ours = all.filter(|one| one["code"] == "FG6045");
    ours.map(|one| one["cause"].as_str().unwrap()).collect()
}

/// Two compilers in one folder compile every outside crate twice, and each run of one makes the
/// other start over.
#[test]
fn clippy_leaves_the_folder_of_tests_that_another_compiler_builds() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    for _ in 0..2 {
        let (rc, doc) = run(&sample, rustup.path(), &TESTS);
        assert_eq!(rc, 0, "{doc}");
        let (rc, doc) = run(&sample, rustup.path(), &LINT);
        assert_eq!(rc, 0, "{doc}");
        assert_eq!(outside_checked(&sample), (0, 1));
    }
}

/// A green from another compiler than the pinned one says so once: from a fresh run, from a stored
/// pass and from a run that stores none.
#[test]
fn a_run_names_the_compiler_that_is_not_the_pinned_one() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    for (args, reused) in [
        (&["run", "unit"][..], false),
        (&["run", "unit"], true),
        (&TESTS, false),
    ] {
        let (rc, doc) = run(&sample, rustup.path(), args);
        assert_eq!(rc, 0, "{doc}");
        assert_eq!(doc["targets"][0]["reused"].is_object(), reused, "{doc}");
        let told = told(&doc);
        assert_eq!(told.len(), 1, "{args:?}: {doc}");
        for part in ["`unit`", OTHER, "1.100.1", "rust-toolchain.toml"] {
            assert!(told[0].contains(part), "{part}: {told:?}");
        }
    }
    // The pinned compiler is no news.
    let given = [RUN_MEMORY, ("RUSTUP_TOOLCHAIN", "1.100.1")];
    let (rc, doc) = run_native_json_in(&sample, sample.dir.path(), &["run", "unit"], &given);
    assert_eq!(rc, 0, "{doc}");
    assert!(told(&doc).is_empty(), "{doc}");
}

/// An agent reads the end of a gate, so the verdict line itself names the compiler.
#[test]
fn a_gate_names_the_compiler_that_is_not_the_pinned_one_on_its_verdict_line() {
    let (sample, rustup) = (workspace(true, RUST, &[""]), two_toolchains());
    let gate = ["gate", "--all"];
    for _ in 0..2 {
        let (rc, doc) = run(&sample, rustup.path(), &gate);
        assert_eq!(rc, 0, "{doc}");
        assert_eq!(told(&doc).len(), 1, "{doc}");
    }
    let env = [
        common::LIGHT_JOBS,
        RUN_MEMORY,
        ("CARGO_BUILD_JOBS", "2"),
        ("RUSTUP_HOME", rustup.path().to_str().unwrap()),
        ("RUSTUP_TOOLCHAIN", "other"),
    ];
    let out = sample.run_in(sample.dir.path(), &gate, &env);
    let text = common::stdout(&out);
    let verdict = text
        .lines()
        .find(|line| line.starts_with("fastgate gate "))
        .unwrap();
    let wanted = format!("Rust {OTHER}, not the pinned 1.100.1");
    assert!(verdict.contains(&wanted), "{text}");
}
