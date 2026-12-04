//! The native runner seeds a real Cargo unit and can rebuild it without writing through a link.

mod script;

use crate::common::{LIGHT_JOBS, assert_json_exit, fixture, git, stdout};
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ARGS: &[&str] = &["run", "rust", "--no-cache", "--why", "--json"];

struct Project {
    area: tempfile::TempDir,
    donor: PathBuf,
    receiver: PathBuf,
    home: PathBuf,
    cargo_home: Option<PathBuf>,
}

impl Project {
    fn new() -> Self {
        let project = Self::scaffold();
        project.finish(MANIFEST, SOURCE);
        project
    }

    fn scaffold() -> Self {
        let area = tempfile::tempdir_in("/dev/shm").expect("scratch on tmpfs");
        let donor = area.path().join("donor");
        let receiver = area.path().join("receiver");
        let home = area.path().join("home");
        fs::create_dir_all(donor.join("src")).unwrap();
        fs::write(donor.join("fastgate.toml"), CONFIG).unwrap();
        fs::write(donor.join(".gitignore"), "/target/\n").unwrap();
        fs::write(
            donor.join("rust-toolchain.toml"),
            include_str!("../../../../../../rust-toolchain.toml"),
        )
        .unwrap();
        fixture::configure_home(&home);
        fs::write(
            home.join("fastgate.toml"),
            "[reserve]\ndisk-floor = '0KiB'\n[builds]\nram-budget = '0KiB'\n",
        )
        .unwrap();
        Self {
            area,
            donor,
            receiver,
            home,
            cargo_home: None,
        }
    }

    fn finish(&self, manifest: &str, source: &str) {
        fs::write(self.donor.join("Cargo.toml"), manifest).unwrap();
        fs::write(self.donor.join("src/lib.rs"), source).unwrap();
        let mut cargo = Command::new(env!("CARGO"));
        cargo.current_dir(&self.donor).arg("generate-lockfile");
        if let Some(home) = &self.cargo_home {
            // Cargo's first fetch touches only the local file:// fixture.
            cargo
                .env("CARGO_HOME", home)
                .env("CARGO_NET_OFFLINE", "false");
        } else {
            cargo.arg("--offline");
        }
        let lock = cargo.output().unwrap();
        assert!(
            lock.status.success(),
            "{}",
            String::from_utf8_lossy(&lock.stderr)
        );
        git(&self.donor, &["init", "-q", "-b", "main"]);
        git(&self.donor, &["add", "-A"]);
        git(&self.donor, &["commit", "-qm", "Cargo fixture"]);
        git(
            &self.donor,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                self.receiver.to_str().unwrap(),
            ],
        );
    }

    fn run(&self, checkout: &Path, enabled: &str, args: &[&str]) -> Output {
        self.run_with(checkout, enabled, args, &[])
    }

    fn run_with(
        &self,
        checkout: &Path,
        enabled: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Output {
        let (mut command, _runtime) = fixture::command(checkout, &self.home);
        command
            .args(args)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
            .env("CARGO_NET_OFFLINE", "true")
            .env("FASTGATE_SEED_BUILDS", enabled);
        if let Some(home) = &self.cargo_home {
            command.env("CARGO_HOME", home);
        }
        command.envs(env.iter().copied()).output().unwrap()
    }

    fn warm(&self) -> PathBuf {
        assert_json_exit(&self.run(&self.donor, "0", ARGS), 0);
        fs::read_dir(self.donor.join("target/debug/build/itoa"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("fingerprint/lib-itoa").is_file())
            .expect("Cargo's dependency unit")
    }

    fn receiver_unit(&self, from: &Path) -> PathBuf {
        self.receiver.join(from.strip_prefix(&self.donor).unwrap())
    }
}

const MANIFEST: &str = r#"
[package]
name = "seed-fixture"
version = "0.1.0"
edition = "2024"

[dependencies]
itoa = "=1.0.19"
"#;
const SOURCE: &str = r#"
#[test]
fn formats() {
    assert_eq!(itoa::Buffer::new().format(42), "42");
}
"#;
const CONFIG: &str = r#"
[defaults]
rust-runner = "cargo-test"

[target.rust]
runner = "rust"
"#;

#[test]
fn parallel_parts_report_the_seed_in_plain_why_output() {
    let project = Project::new();
    project.warm();
    fs::write(
        project.receiver.join("fastgate.toml"),
        format!(
            r#"{CONFIG}
selection = "opt-in"
[target.suite]
runner = "parts"
parts = ["rust", "other"]
[target.other]
runner = "command"
selection = "opt-in"
command = ["true"]
"#
        ),
    )
    .unwrap();
    let run = project.run(
        &project.receiver,
        "1",
        &["run", "suite", "--no-cache", "--verbose", "--why"],
    );
    let text = stdout(&run);
    assert!(
        run.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        text.contains("build seed suite — seeded 1 Cargo dependency unit"),
        "{text}"
    );
}

fn witness(root: &Path) -> Vec<(PathBuf, Vec<u8>, u64, std::time::SystemTime)> {
    let mut result = Vec::new();
    for dir in ["out", "fingerprint"] {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            let file = entry.unwrap().path();
            let stat = file.metadata().unwrap();
            let bytes = fs::read(&file).unwrap();
            result.push((file, bytes, stat.ino(), stat.modified().unwrap()));
        }
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}

#[test]
fn the_seed_keeps_the_donor_identical_even_after_a_forced_rebuild() {
    let project = Project::new();
    let donor = project.warm();
    let before = witness(&donor);
    let receiver = project.receiver_unit(&donor);
    let hash = donor.file_name().unwrap().to_str().unwrap();
    let archive = format!("out/libitoa-{hash}.rlib");
    let dep_info = format!("out/itoa-{hash}.d");

    let run = project.run(&project.receiver, "1", ARGS);
    let result = assert_json_exit(&run, 0);
    let seed = result["targets"][0]["build_seed"][0]
        .as_str()
        .unwrap_or_else(|| panic!("missing Cargo seed in {}", stdout(&run)));
    assert!(seed.contains(project.donor.to_str().unwrap()), "{seed}");
    let log = result["targets"][0]["log"].as_str().unwrap();
    assert!(fs::read_to_string(log).unwrap().contains(seed));
    let inode = donor.join(&archive).metadata().unwrap().ino();
    assert_eq!(receiver.join(&archive).metadata().unwrap().ino(), inode);
    assert_ne!(
        receiver.join(&dep_info).metadata().unwrap().ino(),
        donor.join(&dep_info).metadata().unwrap().ino()
    );
    assert_eq!(witness(&donor), before);

    fs::remove_file(receiver.join("fingerprint/lib-itoa")).unwrap();
    assert_json_exit(&project.run(&project.receiver, "1", ARGS), 0);
    assert_ne!(receiver.join(&archive).metadata().unwrap().ino(), inode);
    assert_eq!(witness(&donor), before);
}

#[test]
fn an_unpublishable_unit_and_a_disabled_seed_both_build_locally() {
    let project = Project::new();
    let donor = project.warm();
    let receiver = project.receiver_unit(&donor);
    let archive = format!(
        "out/libitoa-{}.rlib",
        donor.file_name().unwrap().to_str().unwrap()
    );
    symlink(project.area.path(), donor.join("out/foreign")).unwrap();
    let result = assert_json_exit(&project.run(&project.receiver, "1", ARGS), 0);
    assert!(result["targets"][0]["build_seed"].is_null());
    assert!(!receiver.join("out/foreign").exists());
    assert!(receiver.join("fingerprint/lib-itoa").is_file());
    fs::remove_dir_all(project.receiver.join("target")).unwrap();
    fs::remove_file(donor.join("out/foreign")).unwrap();

    let result = assert_json_exit(&project.run(&project.receiver, "0", ARGS), 0);
    assert!(result["targets"][0]["build_seed"].is_null());
    assert_ne!(
        receiver.join(&archive).metadata().unwrap().ino(),
        donor.join(&archive).metadata().unwrap().ino()
    );
}
