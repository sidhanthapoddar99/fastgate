//! `--git <name>`: gate one of this repository's worktrees from another checkout, as if from
//! inside it. A branch or a commit is answered from the store alone, and no such answer is stored
//! yet.

use super::lanes::{git_calls, recording_git};
use super::{Sample, code, fifo, fixture, guard_off, statuses, with_test_command};
use crate::common::{LIGHT_JOBS, git};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::{Duration, Instant},
};

mod refused;

const ENV: [(&str, &str); 2] = [LIGHT_JOBS, ("FASTGATE_CACHE_SAMPLE_BPS", "0")];

/// Variables for one command, as name and value.
type Env<'a> = &'a [(&'a str, &'a str)];

/// The gate fixture with a second worktree, `slot-1` on the branch `work`, in a folder beside the
/// main tree. A linked worktree's `.git` is a file, so the fake tools log nowhere.
struct Slotted {
    sample: Sample,
    slots: tempfile::TempDir,
    /// The worktree's canonical absolute path.
    slot: PathBuf,
}

impl Slotted {
    fn new(test_command: Option<&str>) -> Self {
        let sample = fixture();
        let root = sample.dir.path();
        for (file, from, to) in [
            ("app/ruff", "../.git/ruff.calls", "/dev/null"),
            ("app/tsc", "\"$controls/tsc.$2\"", "/dev/null"),
            ("app/tsc", "\"$top/.git/tsc.checks\"", "/dev/null"),
        ] {
            let text = fs::read_to_string(root.join(file)).unwrap();
            assert!(text.contains(from), "{file} logs to {from}");
            fs::write(root.join(file), text.replace(from, to)).unwrap();
        }
        if let Some(command) = test_command {
            fs::write(root.join("fastgate.toml"), with_test_command(command)).unwrap();
        }
        git(root, &["commit", "-qam", "log nowhere"]);
        let slots = tempfile::tempdir().unwrap();
        let slot = slots.path().join("slot-1");
        git(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work",
                slot.to_str().unwrap(),
            ],
        );
        let slot = slot.canonicalize().unwrap();
        Self {
            sample,
            slots,
            slot,
        }
    }

    fn main(&self) -> &Path {
        self.sample.dir.path()
    }

    /// `fastgate <args> --json` in `dir`, with its exit checked.
    fn json_in(&self, dir: &Path, args: &[&str], env: &[(&str, &str)], exit: i32) -> Value {
        let mut words = args.to_vec();
        words.push("--json");
        let mut all = ENV.to_vec();
        all.extend_from_slice(env);
        let out = self.sample.run_in(dir, &words, &all);
        let doc: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{words:?} printed no JSON ({e}): {out:?}"));
        assert_eq!(code(&out), exit, "{words:?}: {doc}");
        assert_eq!(doc["command"], "gate", "{words:?}: {doc}");
        doc
    }

    /// The worktree's path from the main tree, as `../<folder>/slot-1`.
    fn relative(&self) -> String {
        let main = self.main().canonicalize().unwrap();
        let slots = self.slots.path().canonicalize().unwrap();
        assert_eq!(main.parent(), slots.parent(), "both are temporary folders");
        let folder = slots.file_name().unwrap().to_str().unwrap();
        format!("../{folder}/slot-1")
    }
}

/// Each rung's cache rows, as (target, decision).
fn decisions(doc: &Value) -> Vec<Vec<(String, String)>> {
    let rungs = doc["rungs"].as_array().unwrap();
    rungs
        .iter()
        .map(|rung| {
            let rows = rung["details"]["cache"].as_array().cloned();
            rows.into_iter()
                .flatten()
                .map(|row| {
                    let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
                    (text("target"), text("decision"))
                })
                .collect()
        })
        .collect()
}

fn assert_same_rows(doc: &Value, inside: &Value, what: &str) {
    for key in ["root", "mode", "base_ref", "base"] {
        assert_eq!(doc[key], inside[key], "{what}: {key}\n{doc}\n{inside}");
    }
    assert_eq!(statuses(doc), statuses(inside), "{what}: {doc}");
    assert_eq!(decisions(doc), decisions(inside), "{what}: {doc}\n{inside}");
}

#[test]
fn a_worktree_gated_from_the_main_tree_gives_the_rows_from_inside_it() {
    if guard_off() {
        return;
    }
    let s = Slotted::new(None);
    let slot = s.slot.to_str().unwrap();
    let calls = tempfile::tempdir().unwrap();
    // `PATH` is part of every key, so the gates inside use the recording git too.
    let path = recording_git(calls.path());
    let plain = [("PATH", path.as_str())];
    // A gate restarts itself without `SHLVL`, so these forms cover the restart as well.
    let restarted = [("PATH", path.as_str()), ("SHLVL", "2")];
    s.json_in(&s.slot, &["gate", "--all"], &plain, 0);
    let inside = s.json_in(&s.slot, &["gate", "--all"], &plain, 0);
    assert_eq!(inside["root"], slot, "{inside}");
    assert_eq!(statuses(&inside), ["passed"; 4], "{inside}");
    let relative = s.relative();
    let forms: [(&[&str], Env<'_>); 4] = [
        (&["gate", "--git", slot, "--all"], &plain),
        (&["--git", "slot-1", "--all"], &restarted),
        (&["gate", "--git", &relative, "--all"], &plain),
        (&["gate", "--git", &relative, "--all"], &restarted),
    ];
    for (form, env) in forms {
        let doc = s.json_in(s.main(), form, env, 0);
        assert_same_rows(&doc, &inside, &format!("{form:?} {env:?}"));
    }
    let after = s.json_in(&s.slot, &["gate", "--all"], &plain, 0);
    assert_same_rows(
        &after,
        &inside,
        "gating from outside left the slot's rows intact",
    );
    let listed = git_calls(calls.path())
        .into_iter()
        .filter(|call| call.starts_with("worktree list"))
        .count();
    assert_eq!(
        listed, 4,
        "each gate resolves its name once: its restart and lane workers never list the worktrees"
    );
}

#[test]
fn the_worktree_handoff_stays_out_of_the_targets_environment() {
    if guard_off() {
        return;
    }
    let s = Slotted::new(Some(r#"test -z \"${_FASTGATE_GIT_RESOLVED+x}\""#));
    s.json_in(&s.slot, &["gate", "--all"], &[], 0);

    let args = ["gate", "--git", "slot-1", "--all"];
    let cached = s.json_in(s.main(), &args, &[], 0);
    assert_eq!(cached["rungs"][2]["details"]["cache"][0]["decision"], "hit");

    let bypass = [args.as_slice(), &["--no-cache"]].concat();
    let fresh = s.json_in(s.main(), &bypass, &[], 0);
    assert_eq!(statuses(&fresh), statuses(&cached));
}

/// `ctl-gate.lock` in a checkout's own Git folder, as the gate takes it: held by another process
/// or not.
fn held(git_dir: &Path) -> bool {
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(git_dir.join("ctl-gate.lock"))
        .unwrap();
    match file.try_lock() {
        Ok(()) => false,
        Err(fs::TryLockError::WouldBlock) => true,
        Err(error) => panic!("{error:?}"),
    }
}

/// Starts `args` in `dir` and waits until `ready` exists.
fn parked(s: &Slotted, dir: &Path, args: &[&str], ready: &Path) -> std::process::Child {
    let mut child = s
        .sample
        .command()
        .current_dir(dir)
        .args(args)
        .envs(ENV)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            let out = child.wait_with_output().unwrap();
            panic!("the gate exited with {status} before its test ran: {out:?}");
        }
        assert!(Instant::now() < deadline, "the gate's test never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

#[test]
fn gating_a_worktree_from_the_main_tree_holds_that_worktrees_lock() {
    if guard_off() {
        return;
    }
    let barrier = tempfile::tempdir().unwrap();
    let (ready, release) = (barrier.path().join("ready"), barrier.path().join("release"));
    fifo(&release);
    let command = format!("touch {}; cat {}", ready.display(), release.display());
    let s = Slotted::new(Some(&command));
    let args = ["gate", "--git", "slot-1", "--all", "--no-cache", "--json"];
    let child = parked(&s, s.main(), &args, &ready);
    let inside = s.json_in(&s.slot, &["gate", "--all"], &[], 3);
    assert!(
        inside.to_string().contains("could not lock the checkout"),
        "{inside}"
    );
    assert_eq!(statuses(&inside), ["not-run"; 4], "{inside}");
    let main_git = s.main().join(".git");
    assert!(held(&main_git.join("worktrees/slot-1")), "the slot is held");
    assert!(!held(&main_git), "the main tree is free");
    fs::write(&release, []).unwrap();
    let out: Output = child.wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["root"], s.slot.to_str().unwrap(), "{doc}");
}
