//! A project that pins no exact release is checked with the toolchain that rustup starts in its
//! folder, and no pass outlives a change of that toolchain.

use super::shared::LINT;
use super::{CLIPPY_CONFIG, clippy_workspace, commit_workspace, host_triple, run_native_json_with};
use crate::common::{Sample, host_rustup_home, write_test_project};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

const FORMAT: &str = "\n[target.format]\nboundary = \"sources\"\nrunner = \"rustfmt\"\nrung = \"format\"\nfollows = [\"test\"]\ntimeout = \"30s\"\n";

fn script(at: &Path, text: &str) {
    fs::write(at, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A project without a toolchain file, and a rustup whose default is `stable`. Its `beta` has no
/// Clippy.
struct Machine {
    sample: Sample,
    rustup: tempfile::TempDir,
    /// The installed toolchain that both hand over to.
    real: PathBuf,
    host: String,
}

impl Machine {
    fn new() -> Self {
        let sample = clippy_workspace(
            "pub fn value() -> i32 {\n    3\n}\n",
            "pub fn check() -> i32 {\n    mathlib::value()\n}\n",
        );
        let host = host_triple(&sample);
        let root = sample.dir.path();
        fs::remove_file(root.join("rust-toolchain.toml")).unwrap();
        let config = format!("{CLIPPY_CONFIG}{FORMAT}");
        write_test_project(root.join("fastgate.toml"), config).unwrap();
        commit_workspace(root);
        let real = Path::new(&host_rustup_home()).join(format!("toolchains/1.100.1-{host}"));
        let machine = Self {
            rustup: tempfile::tempdir().unwrap(),
            sample,
            real,
            host,
        };
        for channel in ["stable", "beta"] {
            let own = machine.toolchain(channel);
            fs::create_dir_all(own.join("bin")).unwrap();
            symlink(machine.real.join("lib"), own.join("lib")).unwrap();
            symlink(machine.real.join("bin/cargo"), own.join("bin/cargo")).unwrap();
            machine.program(channel, "rustc", "");
        }
        for name in ["clippy-driver", "rustfmt"] {
            machine.program("stable", name, "");
        }
        // It starts the driver beside itself, so a script that hands over would start another one.
        let front = "bin/cargo-clippy";
        fs::copy(
            machine.real.join(front),
            machine.toolchain("stable").join(front),
        )
        .unwrap();
        machine.settings("stable", "");
        machine
    }

    fn toolchain(&self, channel: &str) -> PathBuf {
        let name = format!("toolchains/{channel}-{}", self.host);
        self.rustup.path().join(name)
    }

    /// Writes the program `name` of the toolchain `channel`, as an update of it does.
    fn program(&self, channel: &str, name: &str, release: &str) {
        let own = self.toolchain(channel);
        let (real, home) = (self.real.join("bin").join(name), own.display());
        let text = format!(
            "# {release}\nif [ \"$*\" = '--print sysroot' ]; then echo '{home}'; else exec '{}' \"$@\"; fi",
            real.display()
        );
        script(&own.join("bin").join(name), &text);
    }

    /// Rustup's settings, with the toolchain `overrides` for the project's folder.
    fn settings(&self, default: &str, overrides: &str) {
        let mut text = format!(
            "version = \"12\"\ndefault_toolchain = \"{default}-{}\"\n[overrides]\n",
            self.host
        );
        if !overrides.is_empty() {
            let folder = fs::canonicalize(self.sample.dir.path()).unwrap();
            text += &format!("\"{}\" = \"{overrides}-{}\"\n", folder.display(), self.host);
        }
        fs::write(self.rustup.path().join("settings.toml"), text).unwrap();
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
        let mut all = vec![("RUSTUP_HOME", self.rustup.path().to_str().unwrap())];
        all.extend(env);
        run_native_json_with(&self.sample, args, &all)
    }

    /// The units of a lint that ran, where a kept pass answered the others.
    fn ran(&self) -> BTreeSet<String> {
        let (exit, doc) = self.run(&LINT, &[]);
        assert_eq!(exit, 0, "{doc}");
        let units = doc["units"].as_array().unwrap();
        assert_eq!(units.len(), 2, "{doc}");
        let ran = units.iter().filter(|unit| unit["reused"].is_null());
        ran.map(|unit| unit["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// `rustup update` puts another release where the last one was, under the same name.
#[test]
fn no_pass_answers_after_an_update_of_the_toolchain_it_came_from() {
    let machine = Machine::new();
    let named = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
    assert_eq!(machine.ran(), named(&["clippy", "format"]));
    for (program, lose) in [
        ("clippy-driver", &["clippy"][..]),
        ("rustfmt", &["format"]),
        ("rustc", &["clippy", "format"]),
    ] {
        assert_eq!(machine.ran(), named(&[]), "before {program}");
        machine.program("stable", program, "another release");
        assert_eq!(machine.ran(), named(lose), "{program}");
    }
}

/// Clippy runs from the toolchain that Cargo starts there, whatever chose it.
#[test]
fn the_toolchain_is_the_one_that_rustup_starts_in_the_folder() {
    let machine = Machine::new();
    let file = machine.sample.dir.path().join("rust-toolchain.toml");
    let missing = |env: &[(&str, &str)], how: &str| {
        let (exit, doc) = machine.run(&LINT, env);
        assert_eq!(exit, 3, "{how}: {doc}");
        let install = format!(
            "rustup component add clippy --toolchain beta-{}",
            machine.host
        );
        assert!(doc.to_string().contains(&install), "{how}: {doc}");
    };
    missing(&[("RUSTUP_TOOLCHAIN", "beta")], "the variable");
    machine.settings("stable", "beta");
    missing(&[], "an override");
    machine.settings("beta", "");
    missing(&[], "the default");
    machine.settings("stable", "");
    fs::write(&file, "[toolchain]\nchannel = \"beta\"\n").unwrap();
    missing(&[], "the file");
    fs::write(&file, "[toolchain]\nchannel = \"stable\"\n").unwrap();
    let (exit, doc) = machine.run(&LINT, &[]);
    assert_eq!(exit, 0, "{doc}");
}

/// The question starts rustup and a compiler, so the checks of one command share its answer.
#[test]
fn a_command_asks_once_which_toolchain_it_is() {
    let machine = Machine::new();
    let shims = tempfile::tempdir().unwrap();
    let asked = shims.path().join("asked");
    let search = std::env::var_os("PATH").unwrap();
    let mut entries: Vec<_> = std::env::split_paths(&search).collect();
    let real = entries.iter().map(|bin| bin.join("rustc"));
    let real = real.into_iter().find(|at| at.is_file()).unwrap();
    let text = format!(
        "echo \"$*\" >> '{}'\nexec '{}' \"$@\"",
        asked.display(),
        real.display()
    );
    script(&shims.path().join("rustc"), &text);
    entries.insert(0, shims.path().to_owned());
    let search = std::env::join_paths(entries).unwrap();
    let source = machine.sample.dir.path().join("mathlib/src/lib.rs");
    fs::write(source, "pub fn value() -> i32 {\n    4\n}\n").unwrap();
    for what in ["cold", "reused"] {
        fs::write(&asked, "").unwrap();
        let (exit, doc) = machine.run(&["gate"], &[("PATH", search.to_str().unwrap())]);
        assert_eq!(exit, 0, "{what}: {doc}");
        let asked = fs::read_to_string(&asked).unwrap();
        let homes = asked.lines().filter(|line| *line == "--print sysroot");
        assert_eq!(homes.count(), 1, "{what}: {asked}");
    }
}
