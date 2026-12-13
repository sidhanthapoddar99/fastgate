//! Real Cargo builds in the checkout's one RAM folder, under a budget smaller than the lease.

use super::rust_group::{calls, recording};
use crate::common::{Sample, code, fixture, git, guard_off, scratch_runtime};
use serde_json::Value;
use std::fs;
use std::process::Command;

/// Two targets that share a Cargo build, on a machine that lets RAM builds take 1 GiB.
fn project() -> Option<Sample> {
    let swap = fs::read_to_string("/proc/swaps").expect("host swap status");
    if guard_off() || swap.lines().skip(1).any(|line| !line.trim().is_empty()) {
        return None;
    }
    let sample = Sample::new();
    let (root, home) = (sample.dir.path(), sample.home.path().join("fastgate"));
    fs::create_dir_all(&home).expect("home");
    let budget = format!("{}[ram]\nbudget = '1GiB'\n", fixture::DISK_RESERVE);
    fs::write(home.join("fastgate.toml"), budget).expect("RAM budget");
    let mut config = String::new();
    let mut lock = "version = 4\n".to_owned();
    for name in ["alpha", "beta"] {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("src")).expect("crate");
        let package = format!("name = \"{name}\"\nversion = \"0.1.0\"\n");
        let manifest = format!("[package]\n{package}edition = \"2024\"\n");
        fs::write(folder.join("Cargo.toml"), manifest).expect("manifest");
        let source = format!("#[test]\nfn {name}() {{}}\n");
        fs::write(folder.join("src/lib.rs"), source).expect("source");
        config += &format!("[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\n");
        lock += &format!("\n[[package]]\n{package}");
    }
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(root.join("Cargo.lock"), lock).expect("lockfile");
    let workspace = "[workspace]\nresolver = '3'\nmembers = ['alpha', 'beta']\n";
    fs::write(root.join("Cargo.toml"), workspace).expect("workspace");
    Some(sample)
}

/// fastgate in the sample, on the one queue its runs share, with the Cargo at `path` and 2 GiB of
/// memory for each target.
fn command(sample: &Sample, path: Option<&str>, args: &[&str]) -> Command {
    let home = sample.home.path().join("fastgate");
    let (mut cmd, _unused) = fixture::command(sample.dir.path(), &home);
    let queue = sample.runtime();
    cmd.env("FASTGATE_PRIVATE_QUEUE", &queue)
        .env("FG_TEST_RUNTIME", scratch_runtime(&queue))
        .env("FG_TEST_COLD_MEMORY_MIB", "2048")
        .envs(path.map(|path| ("PATH", path)))
        .args(args)
        .args(["--json", "--no-cache"]);
    cmd
}

fn finish(mut command: Command) -> (i32, Value) {
    let out = command.output().expect("fastgate");
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| panic!("{why}: {out:?}"));
    (code(&out), doc)
}

/// Each target's placement and its reason.
fn placements(doc: &Value) -> Vec<(&str, &str)> {
    let targets = doc["targets"].as_array();
    targets
        .unwrap_or_else(|| panic!("{doc:#}"))
        .iter()
        .map(|target| {
            let reason = target["build_placement_reason"].as_str();
            let placement = target["build_placement"].as_str();
            (placement.unwrap_or_default(), reason.unwrap_or_default())
        })
        .collect()
}

#[test]
fn the_targets_of_a_run_share_one_build_in_the_ram_folder() {
    let Some(sample) = project() else { return };
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    for builds in 1..=2 {
        let (exit, doc) = finish(command(&sample, Some(&path), &["run", "alpha", "beta"]));
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(placements(&doc), [("ram", ""); 2], "{doc:#}");
        assert_eq!(calls(tools.path()).len(), builds, "one Cargo call per run");
    }
    assert!(!sample.dir.path().join("target").exists());
}

#[test]
fn an_edit_that_keeps_the_old_file_time_is_built_again_in_ram() {
    let Some(sample) = project() else { return };
    let words = ["run", "alpha", "beta"];
    let (exit, doc) = finish(command(&sample, None, &words));
    assert_eq!(exit, 0, "{doc:#}");
    let source = sample.dir.path().join("beta/src/lib.rs");
    let built = fs::metadata(&source).and_then(|meta| meta.modified());
    let built = built.expect("the time Cargo built from");
    fs::write(&source, "#[test]\nfn beta() { panic!() }\n").expect("edit");
    let file = fs::File::options().write(true).open(&source);
    let kept = file.and_then(|file| file.set_modified(built));
    kept.expect("the old time");
    let (exit, doc) = finish(command(&sample, None, &words));
    assert_eq!(exit, 1, "Cargo calls the old program fresh: {doc:#}");
    // The failure can stop the run before the other target starts.
    assert_eq!(placements(&doc)[1], ("ram", ""), "{doc:#}");
    let rebuilt = &doc["targets"][1]["stale_build_guard"]["files"];
    assert_eq!(*rebuilt, serde_json::json!(["beta/src/lib.rs"]), "{doc:#}");
}

#[test]
fn a_run_whose_checkout_builds_elsewhere_puts_every_target_on_disk() {
    let Some(sample) = project() else { return };
    let words = ["run", "alpha", "beta"];
    let (_, first) = finish(command(&sample, None, &words));
    assert_eq!(placements(&first), [("ram", ""); 2], "{first:#}");
    let folders = sample.runtime().join("fastgate/queue/v5/ram-builds-v2");
    let mut folders = fs::read_dir(folders).expect("RAM folders");
    let folder = folders.next().expect("the checkout's").expect("folder");
    // A live run of the checkout holds this lock.
    let pin = fs::File::options()
        .write(true)
        .open(folder.path().join("pin"));
    let pin = pin.expect("pin");
    pin.try_lock().expect("no run holds the folder");
    let (exit, second) = finish(command(&sample, None, &words));
    assert_eq!(exit, 0, "{second:#}");
    let why = "RAM cache placement could not be proved: this checkout's RAM target is still pinned";
    assert_eq!(placements(&second), [("disk", why); 2], "{second:#}");
}

#[test]
fn a_gate_builds_its_tests_in_ram() {
    let Some(sample) = project() else { return };
    let root = sample.dir.path();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "workspace"]);
    let (exit, doc) = finish(command(&sample, None, &["gate", "--test-all"]));
    assert_eq!(exit, 0, "{doc:#}");
    let tests = &doc["rungs"][2]["details"];
    assert_eq!(placements(tests), [("ram", ""); 2], "{doc:#}");
    assert!(!root.join("target").exists());
}

#[test]
fn a_full_ram_folder_is_no_verdict_on_the_code() {
    let Some(sample) = project() else { return };
    let tools = tempfile::tempdir().expect("tools");
    let full = r#"
case "$*" in *--no-run*)
    echo '{"reason":"build-finished","success":false}'
    echo 'error: failed to write: No space left on device (os error 28)' >&2
    exit 101 ;;
esac
"#;
    let path = fixture::cargo_shim(tools.path(), full);
    let (exit, doc) = finish(command(&sample, Some(&path), &["run", "beta"]));
    assert_eq!(exit, 3, "{doc:#}");
    assert!(doc.to_string().contains("ran out of room"), "{doc:#}");
    let config = sample.home.path().join("fastgate/fastgate.toml");
    fs::write(config, fixture::DISK_RESERVE).expect("no RAM budget");
    let (exit, doc) = finish(command(&sample, Some(&path), &["run", "beta"]));
    assert_eq!(exit, 1, "on disk the failure is the project's: {doc:#}");
}
