//! Real Cargo builds with a RAM cache smaller than the lease.

mod outputs;

use super::rust_group::{calls, recording};
use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::kinds::kind;
use crate::common::{Sample, commit, document, fixture, guard_off, has_swap, write};
use fastgate_base::ram_builds::{FOLDER_FROM_SHELL, FOLDER_OUTSIDE};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The home without a word about memory for builds.
const RESERVE: &str = "reserve: { disk-floor: 0KiB }\n";
const BOTH: [&str; 3] = ["run", "rust.alpha", "rust.beta"];

/// Two checks that share a Cargo build, on a machine that lets RAM builds take 1 GiB.
fn project() -> Option<Sample> {
    if guard_off() || has_swap() {
        return None;
    }
    let rust = boundary("alpha: { packages: [alpha] }\nbeta: { packages: [beta] }");
    let sample = Sample::with_config(&[("boundaries/rust.yaml", &rust)]);
    let root = sample.dir.path();
    home(&sample, &format!("{RESERVE}ram: {{ budget: 1GiB }}\n"));
    let mut lock = "version = 4\n".to_owned();
    for name in ["alpha", "beta"] {
        lock += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    }
    write(root, "Cargo.lock", &lock);
    let crates = [
        ("alpha", "", "#[test]\nfn alpha() {}\n"),
        ("beta", "", "#[test]\nfn beta() {}\n"),
    ];
    write_workspace(root, &crates);
    Some(sample)
}

/// Makes `text` the settings of the machine.
fn home(sample: &Sample, text: &str) {
    write(sample.home.path(), "fastgate/fastgate.yaml", text);
}

/// fastgate in the sample, on the one queue its runs share, with the Cargo at `path` and 2 GiB of
/// memory for each check. Cargo keeps no incremental files where `CI` is set.
fn command(sample: &Sample, path: Option<&str>, args: &[&str]) -> Command {
    let mut cmd = sample.kept_command();
    cmd.env("FG_TEST_COLD_MEMORY_MIB", "2048")
        .env_remove("CI")
        .envs(path.map(|path| ("PATH", path)))
        .args(args)
        .args(["--json", "--no-cache"]);
    cmd
}

fn finish(mut command: Command) -> (Value, i32) {
    document(&command.output().expect("fastgate"))
}

/// Each check's placement and its reason.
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
fn the_checks_of_a_run_share_one_build_with_incremental_files_in_ram() {
    let Some(sample) = project() else { return };
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    for builds in 1..=2 {
        let (doc, exit) = finish(command(&sample, Some(&path), &BOTH));
        assert_eq!(exit, 0, "{doc:#}");
        if builds == 1 {
            assert!(placements(&doc).iter().all(|(place, _)| *place == "disk"));
        } else {
            assert_eq!(placements(&doc), [("ram", ""); 2], "{doc:#}");
        }
        assert_eq!(calls(tools.path()).len(), builds, "one Cargo call per run");
    }
    assert!(sample.dir.path().join("target/debug/build").is_dir());
}

#[test]
fn an_edit_that_keeps_the_old_file_time_is_built_again_in_ram() {
    let Some(sample) = project() else { return };
    let (doc, exit) = finish(command(&sample, None, &BOTH));
    assert_eq!(exit, 0, "{doc:#}");
    let source = sample.dir.path().join("beta/src/lib.rs");
    let built = fs::metadata(&source).and_then(|meta| meta.modified());
    let built = built.expect("the time Cargo built from");
    fs::write(&source, "#[test]\nfn beta() { panic!() }\n").expect("edit");
    let file = fs::File::options().write(true).open(&source);
    let kept = file.and_then(|file| file.set_modified(built));
    kept.expect("the old time");
    let (doc, exit) = finish(command(&sample, None, &BOTH));
    assert_eq!(exit, 1, "Cargo calls the old program fresh: {doc:#}");
    // The failure can stop the run before the other check starts.
    assert_eq!(placements(&doc)[1], ("ram", ""), "{doc:#}");
    let rebuilt = &doc["targets"][1]["stale_build_guard"]["files"];
    assert_eq!(*rebuilt, serde_json::json!(["beta/src/lib.rs"]), "{doc:#}");
}

#[test]
fn a_run_whose_checkout_builds_elsewhere_puts_every_check_on_disk() {
    let Some(sample) = project() else { return };
    assert_eq!(finish(command(&sample, None, &BOTH)).1, 0);
    let (first, _) = finish(command(&sample, None, &BOTH));
    assert_eq!(placements(&first), [("ram", ""); 2], "{first:#}");
    let folders = sample.runtime().join("fastgate/queue/v5/ram-builds-v3");
    let mut folders = fs::read_dir(folders).expect("RAM folders");
    let folder = folders.next().expect("the checkout's").expect("folder");
    // A live run of the checkout holds this lock.
    let pin = fs::File::options()
        .write(true)
        .open(folder.path().join("pin"));
    let pin = pin.expect("pin");
    pin.try_lock().expect("no run holds the folder");
    let (second, exit) = finish(command(&sample, None, &BOTH));
    assert_eq!(exit, 0, "{second:#}");
    let why =
        "RAM cache placement could not be proved: this checkout's RAM cache entry is still pinned";
    assert_eq!(placements(&second), [("disk", why); 2], "{second:#}");
    for check in second["targets"].as_array().expect("the checks") {
        let skipped = check["ram_skipped"].as_str().unwrap_or_default();
        assert!(!skipped.is_empty() && why.ends_with(skipped), "{check:#}");
    }
}

#[test]
fn a_gate_builds_its_tests_in_ram() {
    let Some(sample) = project() else { return };
    let root = sample.dir.path();
    commit(root, "workspace");
    assert_eq!(finish(command(&sample, None, &BOTH)).1, 0);
    write(
        root,
        "beta/src/lib.rs",
        "#[test]\nfn beta() {}\n\n#[test]\nfn beta_two() {}\n",
    );
    let (doc, exit) = finish(command(&sample, None, &["run", "--only", "tests"]));
    assert_eq!(exit, 0, "{doc:#}");
    let tests = &kind(&doc, "tests");
    assert_eq!(placements(tests), [("ram", ""); 2], "{doc:#}");
    assert!(
        tests["ram_cache"]["rust"]["units_in_ram"].as_u64() > Some(0),
        "{doc:#}"
    );
    assert!(root.join("target/debug/build").is_dir());
}

#[test]
fn a_full_ram_folder_is_no_verdict_on_the_code() {
    let Some(sample) = project() else { return };
    let tools = tempfile::tempdir().expect("tools");
    assert_eq!(finish(command(&sample, None, &["run", "rust.beta"])).1, 0);
    let full = r#"
case "$*" in *--no-run*)
    echo '{"reason":"build-finished","success":false}'
    echo 'error: failed to write: No space left on device (os error 28)' >&2
    exit 101 ;;
esac
"#;
    let path = fixture::cargo_shim(tools.path(), full);
    let (doc, exit) = finish(command(&sample, Some(&path), &["run", "rust.beta"]));
    assert_eq!(exit, 3, "{doc:#}");
    assert!(doc.to_string().contains("ran out of room"), "{doc:#}");
    home(&sample, RESERVE);
    let (doc, exit) = finish(command(&sample, Some(&path), &["run", "rust.beta"]));
    assert_eq!(exit, 1, "on disk the failure is the project's: {doc:#}");
}

#[test]
fn overlapping_checkout_writes_disk_sessions_without_consuming_the_pinned_copy() {
    let Some(sample) = project() else { return };
    let args = ["run", "rust.beta"];
    assert_eq!(finish(command(&sample, None, &args)).1, 0);
    let root = sample.dir.path();
    write(root, "beta/src/lib.rs", "#[test] fn one() {}");
    let (doc, exit) = finish(command(&sample, None, &args));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(placements(&doc)[0].0, "ram");
    let folders = sample.runtime().join("fastgate/queue/v5/ram-builds-v3");
    let owner = folders.read_dir().unwrap().next().unwrap().unwrap().path();
    let pin = fs::File::open(owner.join("pin")).unwrap();
    pin.try_lock().unwrap();
    let before = fastgate_base::fs::size::allocated(&owner.join("target")).unwrap();
    write(root, "beta/src/lib.rs", "#[test] fn two() { panic!() }");
    let (doc, exit) = finish(command(&sample, None, &args));
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(placements(&doc)[0].0, "disk");
    assert_eq!(
        before,
        fastgate_base::fs::size::allocated(&owner.join("target")).unwrap()
    );
    drop(pin);
    write(root, "beta/src/lib.rs", "#[test] fn three() {}");
    assert_eq!(finish(command(&sample, None, &args)).1, 0);
}

#[test]
fn missing_crate_incremental_folders_report_disk_then_next_edit_reports_ram() {
    let Some(sample) = project() else { return };
    let root = sample.dir.path();
    let args = ["run", "rust.beta"];
    let (first, exit) = finish(command(&sample, None, &args));
    assert_eq!(exit, 0, "{first:#}");
    assert_eq!(placements(&first)[0].0, "disk", "{first:#}");

    // Remove the crates' incremental folders while keeping one other folder so the run still
    // claims a RAM folder, then edit so Cargo actually invokes rustc.
    let inc = root.join("target/debug/incremental");
    for entry in fs::read_dir(&inc).expect("incremental dir").flatten() {
        fs::remove_dir_all(entry.path()).expect("remove crate incremental");
    }
    fs::create_dir(inc.join("other-0")).expect("keep one unrelated folder");

    write(
        root,
        "beta/src/lib.rs",
        "#[test]\nfn beta() {}\n// edit 1\n",
    );
    let (second, exit) = finish(command(&sample, None, &args));
    assert_eq!(exit, 0, "{second:#}");
    let (place, reason) = placements(&second)[0];
    assert_eq!(place, "disk", "0 units in RAM must say disk: {second:#}");
    assert!(
        reason.contains("0 of ") && reason.contains("no earlier build of it on the disk"),
        "unexpected reason: {reason} in {second:#}"
    );
    assert!(
        second["ram_cache"]["rust"]["units"].as_u64() > Some(0)
            && second["ram_cache"]["rust"]["units_in_ram"].as_u64() == Some(0),
        "{second:#}"
    );

    // The build above left its notes on disk, so the next edit runs in RAM again.
    write(
        root,
        "beta/src/lib.rs",
        "#[test]\nfn beta() {}\n// edit 2\n",
    );
    let (third, exit) = finish(command(&sample, None, &args));
    assert_eq!(exit, 0, "{third:#}");
    assert_eq!(placements(&third)[0].0, "ram", "{third:#}");
    assert!(
        third["ram_cache"]["rust"]["units_in_ram"].as_u64() > Some(0),
        "{third:#}"
    );
}

/// The checks of a project whose `alpha` and `beta` need the crate `dep`, `beta` with one more
/// feature of it. `alpha` has run, so `dep` is known, and `beta` needs another build of it.
fn with_a_feature() -> Option<Sample> {
    let sample = project()?;
    let root = sample.dir.path();
    let usual = "[dependencies]\ndep = { path = '../dep' }\n";
    let more = "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n";
    let alpha = "#[test]\nfn alpha() { assert_eq!(dep::value(), 1); }\n";
    let beta = "#[test]\nfn beta() { assert_eq!(dep::value(), 2); }\n";
    let dep = ("dep", "[features]\nextra = []\n", "");
    write_workspace(root, &[dep, ("alpha", usual, alpha), ("beta", more, beta)]);
    with_extra(&sample, "2");
    generate_lockfile(root);
    let (doc, exit) = finish(command(&sample, None, &["run", "rust.alpha"]));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(placements(&doc)[0].0, "disk", "{doc:#}");
    Some(sample)
}

/// Gives `dep` this value where its feature is on.
fn with_extra(sample: &Sample, value: &str) {
    let code = format!("if cfg!(feature = \"extra\") {{ {value} }} else {{ 1 }}");
    let code = format!("pub fn value() -> u32 {{ {code} }}\n");
    write(sample.dir.path(), "dep/src/lib.rs", &code);
}

/// Runs the tests of `beta` after an edit to `dep`.
fn beta_with(sample: &Sample, value: &str) -> (Value, i32) {
    with_extra(sample, value);
    finish(command(sample, None, &["run", "rust.beta"]))
}

#[test]
fn a_known_crate_with_another_feature_goes_to_ram_although_it_is_a_new_unit() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let of_dep = || {
        let mut all = sessions(&sample.dir.path().join("target"));
        all.retain(|path| path.to_string_lossy().contains("/incremental/dep-"));
        all
    };
    let known = of_dep();
    assert_eq!(known.len(), 1, "{known:?}");
    let (doc, exit) = beta_with(&sample, "2");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(placements(&doc)[0].0, "ram", "{doc:#}");
    let in_ram = &doc["ram_cache"]["rust"]["units_in_ram"];
    assert_eq!(in_ram, 1, "`beta` itself was never built: {doc:#}");
    assert_eq!(of_dep(), known, "`dep` wrote its notes to the disk");
}

#[test]
fn a_new_unit_that_did_not_compile_at_first_still_goes_to_ram() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let (broken, exit) = beta_with(&sample, "\"no number\"");
    assert_ne!(exit, 0, "{broken:#}");
    let (doc, exit) = beta_with(&sample, "2");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["ram_cache"]["rust"]["units_in_ram"], 1, "{doc:#}");
}

#[test]
fn notes_that_only_ram_had_can_be_lost_and_a_plain_cargo_call_needs_no_repair() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    assert_eq!(beta_with(&sample, "2").1, 0);
    let cache = sample.runtime().join("fastgate/queue/v5/ram-builds-v3");
    fs::remove_dir_all(&cache).expect("the RAM is lost");
    let (doc, exit) = beta_with(&sample, "3");
    assert_eq!(exit, 1, "the test sees the edit: {doc:#}");
    assert_eq!(placements(&doc), [("ram", "")], "{doc:#}");

    with_extra(&sample, "2");
    let target = sample.dir.path().join("target");
    let mut cargo = Command::new("cargo");
    cargo.args(["test", "--offline", "-p", "beta", "--target-dir"]);
    cargo.arg(&target).current_dir(sample.dir.path());
    let out = cargo.env_remove("CI").output().expect("cargo");
    assert!(out.status.success(), "{out:?}");
    assert!(sessions(&target).iter().all(|path| !path.is_symlink()));
    let (doc, exit) = beta_with(&sample, "4");
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(placements(&doc), [("ram", "")], "{doc:#}");
}

/// Makes `folder` the build folder that the project names for its Rust tests.
fn name_folder(sample: &Sample, folder: &Path) {
    let rust = format!("target-dir: '{}'\n", folder.display());
    write(sample.dir.path(), ".fastgate/languages/rust.yaml", &rust);
}

/// A project that builds in a folder of its own, with a value of a Cargo profile, and that folder,
/// which a first run has filled.
fn with_own_folder() -> Option<(Sample, PathBuf)> {
    let sample = project()?;
    let root = sample.dir.path();
    let rust = boundary("beta: { packages: [beta] }") + "env: { CARGO_PROFILE_TEST_DEBUG: '0' }\n";
    write(root, ".fastgate/boundaries/rust.yaml", &rust);
    name_folder(&sample, Path::new("target/native"));
    let (doc, exit) = finish(command(&sample, None, &["run", "rust.beta"]));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(placements(&doc)[0].0, "disk", "{doc:#}");
    let folder = root.join("target/native");
    Some((sample, folder))
}

/// Runs the tests of `beta` after an edit to this code, and says where it was built.
#[track_caller]
fn edited(sample: &Sample, code: &str, exit: i32) -> String {
    write(sample.dir.path(), "beta/src/lib.rs", code);
    let (doc, got) = finish(command(sample, None, &["run", "rust.beta"]));
    assert_eq!(got, exit, "{doc:#}");
    placements(&doc)[0].0.to_owned()
}

/// The compiler's finished sessions below `folder`.
fn sessions(folder: &Path) -> Vec<PathBuf> {
    let units = fs::read_dir(folder.join("debug/incremental")).expect("incremental files");
    let units = units.map(|unit| unit.expect("unit").path());
    let all = units.flat_map(|unit| fs::read_dir(unit).expect("sessions"));
    let mut all: Vec<_> = all.map(|entry| entry.expect("session").path()).collect();
    all.retain(|path| path.is_dir());
    all.sort();
    all
}

#[test]
fn a_folder_that_the_project_names_keeps_its_programs_and_sends_new_sessions_to_ram() {
    let Some((sample, folder)) = with_own_folder() else {
        return;
    };
    let first = sessions(&folder);
    assert!(!first.is_empty());
    assert_eq!(edited(&sample, "#[test] fn one() {}", 0), "ram");
    assert_eq!(edited(&sample, "#[test] fn two() { panic!() }", 1), "ram");
    assert_eq!(
        sessions(&folder),
        first,
        "an edit wrote sessions to the disk"
    );
    assert!(folder.join("debug/build").is_dir());
    assert!(!sample.dir.path().join("target/debug").exists());
}

#[test]
fn a_plain_cargo_call_and_a_lost_ram_folder_need_no_repair_of_a_named_folder() {
    let Some((sample, folder)) = with_own_folder() else {
        return;
    };
    assert_eq!(edited(&sample, "#[test] fn one() {}", 0), "ram");
    let root = sample.dir.path();
    write(root, "beta/src/lib.rs", "#[test] fn by_hand() {}");
    let mut cargo = Command::new("cargo");
    cargo.args(["test", "--offline", "-p", "beta", "--target-dir"]);
    cargo.arg(&folder).current_dir(root).env_remove("CI");
    let out = cargo.env("CARGO_PROFILE_TEST_DEBUG", "0").output();
    let out = out.expect("cargo");
    let told = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && told.contains("by_hand"), "{out:?}");
    assert!(sessions(&folder).iter().all(|path| !path.is_symlink()));
    assert_eq!(edited(&sample, "#[test] fn two() { panic!() }", 1), "ram");

    let cache = sample.runtime().join("fastgate/queue/v5/ram-builds-v3");
    fs::remove_dir_all(&cache).expect("the RAM is lost");
    assert_eq!(edited(&sample, "#[test] fn three() {}", 0), "ram");
}

#[test]
fn a_build_folder_outside_the_project_stays_on_disk_and_the_run_says_why() {
    let Some(sample) = project() else { return };
    let outside = tempfile::tempdir().expect("another folder");
    let run = |variable: Option<&Path>| {
        let mut command = command(&sample, None, &["run", "rust.beta"]);
        command.envs(variable.map(|folder| ("CARGO_TARGET_DIR", folder)));
        let (doc, exit) = finish(command);
        assert_eq!(exit, 0, "{doc:#}");
        doc
    };
    let doc = run(Some(&sample.dir.path().join("target/shell")));
    assert_eq!(placements(&doc), [("disk", FOLDER_FROM_SHELL)], "{doc:#}");
    name_folder(&sample, outside.path());
    let doc = run(None);
    assert_eq!(placements(&doc), [("disk", FOLDER_OUTSIDE)], "{doc:#}");
}

#[test]
fn zero_budget_releases_only_that_homes_builds_on_the_shared_queue() {
    let Some(sample) = with_a_feature() else {
        return;
    };
    let Some(other) = with_a_feature() else {
        return;
    };
    let build = |project| {
        let mut cmd = command(project, None, &["run", "rust.alpha"]);
        cmd.env("FASTGATE_PRIVATE_QUEUE", sample.runtime())
            .env("FG_TEST_RAM_SECONDS", "0");
        let (doc, exit) = finish(cmd);
        assert_eq!(exit, 0, "{doc:#}");
        placements(&doc)[0].0.to_owned()
    };
    let cache = sample.runtime().join("fastgate/queue/v5/ram-builds-v3");
    let folder = |project: &Sample| {
        let id = fastgate_store::ProjectId::from_git_common_dir(project.dir.path());
        cache.join(id.folder_name())
    };
    for project in [&sample, &other] {
        with_extra(project, "3");
        assert_eq!(build(project), "ram");
        assert!(folder(project).is_dir());
    }
    let mine = sample.dir.path().join("target");
    let peer = other.dir.path().join("target");
    let before = (sessions(&mine), sessions(&peer));
    home(&sample, &format!("{RESERVE}ram: {{ budget: 0GiB }}\n"));
    assert_eq!(build(&sample), "disk");
    assert!(folder(&other).is_dir());
    assert_eq!(
        sessions(&peer),
        before.1,
        "no new session in the other home"
    );
    assert!(!folder(&sample).exists());
    assert_ne!(sessions(&mine), before.0, "the owner's notes were saved");
}
