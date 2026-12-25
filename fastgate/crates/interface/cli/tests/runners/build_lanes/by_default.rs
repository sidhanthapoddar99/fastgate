//! Which checkouts share their builds when the project says nothing, and how quiet that is.

use super::{Lab, RUN, Report, commit, release, write};
use crate::common::git;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const NO_RAM: &str =
    "builds in memory need `ram.budget` in `~/.fastgate/fastgate.yaml`, above zero";

impl Lab {
    /// A project whose config does not name the setting.
    pub(super) fn silent() -> Option<Self> {
        let lab = Self::new()?;
        let config =
            crate::common::project_text(lab.first().join("fastgate.toml")).expect("config");
        let config = config.replace("rust.test.share-builds = true\n", "");
        assert!(!config.contains("share-builds"));
        write(
            lab.first(),
            "fastgate.toml",
            &crate::common::bounded(config),
        );
        commit(lab.first());
        Some(lab)
    }
}

/// That a run built in its checkout's own folder exactly as one that has no lanes at all.
#[track_caller]
fn kept_to_itself(lab: &Lab, root: &Path, report: &Report) {
    report.built_outside(NO_RAM);
    assert_eq!(report.target()["build_placement_reason"], NO_RAM);
    assert_eq!(report.doc["diagnostics"], Value::Array(Vec::new()));
    assert!(!report.stderr.contains("lane"), "{report:?}");
    assert!(root.join("target/debug/build").exists());
    assert!(!lab.lanes().exists());
}

#[test]
fn a_linked_worktree_shares_by_default_and_no_other_checkout_does() {
    let Some(lab) = Lab::silent() else { return };
    let first = lab.first();
    let at = |name: &str| lab.more.path().join(name);
    let (clone, plain) = (at("clone"), at("plain"));
    let clone_at = clone.to_str().expect("UTF-8");
    git(first, &["clone", "-q", ".", clone_at]);
    Lab::give(&clone, 1, 1);
    let copied = Command::new("cp").arg("-a").args([&clone, &plain]).status();
    assert!(copied.expect("cp").success());
    fs::remove_dir_all(plain.join(".git")).expect("no Git");
    for root in [first, &clone, &plain] {
        kept_to_itself(&lab, root, &lab.run(root));
    }
    let linked = lab.checkout("linked", 2);
    let off = "rust.test.share-builds=false";
    let report = lab.report(&linked, &[&RUN[..], &["--set", off]].concat());
    kept_to_itself(&lab, &linked, &report);
    fs::remove_dir_all(linked.join("target")).expect("the worktree's own builds");
    lab.run(&linked).built_in(1, 0);
    assert!(!linked.join("target/debug/build").exists());
    let on = "rust.test.share-builds=true";
    let report = lab.report(first, &[&RUN[..], &["--set", on]].concat());
    report.built_in(1, 0);
}

#[test]
fn a_run_that_did_not_ask_to_share_is_quiet_when_it_cannot() {
    let Some(lab) = Lab::silent() else { return };
    let linked = lab.checkout("linked", 2);
    let run = |words: &[&str]| {
        let mut command = lab.command(&linked, &[&RUN[..], words].concat());
        Report::of(command.env("RUSTC_WRAPPER", ""))
    };
    let warns = |report: &Report| report.doc["diagnostics"].to_string().contains("FG6035");
    let quiet = run(&[]);
    quiet.built_outside("`RUSTC_WRAPPER` is set");
    assert!(!warns(&quiet), "{quiet:?}");
    let mut text = lab.text(&linked, &RUN);
    let text = text.env("RUSTC_WRAPPER", "").output().expect("fastgate");
    let text = [text.stdout, text.stderr].concat();
    assert!(
        !String::from_utf8_lossy(&text).contains("build lane"),
        "{text:?}"
    );
    let asked = run(&["--set", "rust.test.share-builds=true"]);
    asked.built_outside("`RUSTC_WRAPPER` is set");
    assert!(warns(&asked), "{asked:?}");
}

#[test]
fn a_run_that_did_not_ask_to_share_starts_in_time_when_every_lane_stays_busy() {
    let Some(lab) = Lab::silent() else { return };
    let (a, b) = (lab.checkout("a", 1), lab.checkout("b", 2));
    lab.run(&a).built_in(1, 0);
    let off = "rust.test.share-builds=false";
    let warm = lab.report(&b, &[&RUN[..], &["--set", off]].concat());
    warm.built_outside(NO_RAM);
    lab.patience(Duration::from_secs(600));
    let holder = lab.hold(&a);
    let soon = [&RUN[..], &["--set", "target.app.timeout=16s"]].concat();
    let report = lab.report(&b, &soon);
    release(&a, holder);
    report.built_outside("every build lane stayed busy");
    assert!(!report.doc["diagnostics"].to_string().contains("FG6035"));
}
