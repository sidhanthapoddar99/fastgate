//! A run that gave its answer cleans what Cargo keeps for old builds, and nothing else changes.

use super::{Lab, RUN, write};
use crate::common::conforms;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn aged(path: &Path, hours: u64) {
    let then = SystemTime::now() - Duration::from_secs(hours * 60 * 60);
    let file = File::open(path).expect("a path");
    file.set_modified(then).expect("a time");
}

/// Twelve versions of `app` in a build folder, each a day older than the one before, as builds with
/// other features leave them there.
fn plant(build: &Path) {
    for number in 0..12_u64 {
        let version = format!("debug/incremental/app-{number:013}");
        let file = write(build, &format!("{version}/s-a-b-c/data.bin"), "12345");
        aged(file.parent().expect("a session"), number * 24);
        aged(&build.join(version), number * 24);
    }
}

/// The versions of `app` in a build folder.
fn versions(build: &Path) -> BTreeSet<String> {
    let names = fs::read_dir(build.join("debug/incremental")).expect("versions");
    let names = names.map(|entry| entry.expect("a version").file_name());
    let names = names.map(|name| name.into_string().expect("a name"));
    names.filter(|name| name.starts_with("app-")).collect()
}

/// Lets the next run clean the folder that keeps the time of its last cleanup in `beside`.
fn a_day_later(lab: &Lab, beside: &Path) {
    crate::common::looks::a_day_later(&lab.home().join("cache"));
    aged(&beside.join(".fastgate-old-builds/ended"), 25);
}

/// A project that ran once, and now has old builds in its own target folder that are due to go.
fn with_old_builds() -> Option<(Lab, PathBuf)> {
    let lab = Lab::silent()?;
    let target = lab.first().join("target");
    assert_eq!(lab.run(lab.first()).exit, 0);
    assert!(versions(&target).len() < 8);
    plant(&target);
    a_day_later(&lab, &target);
    Some((lab, target))
}

#[test]
fn a_run_cleans_old_builds_once_a_day_after_its_answer_and_says_so() {
    let Some((lab, target)) = with_old_builds() else {
        return;
    };
    let mut text = lab.text(lab.first(), &RUN);
    let out = text.output().expect("fastgate");
    let said = String::from_utf8_lossy(&out.stderr);
    let line = format!("of old incremental Rust builds in {}", target.display());
    assert!(out.status.success() && said.contains(&line), "{out:?}");
    assert_eq!(versions(&target).len(), 8);
    // A look was done today, and one read says so, whatever the folder itself says.
    plant(&target);
    aged(&target.join(".fastgate-old-builds/ended"), 25);
    let all = versions(&target).len();
    assert_eq!(lab.run(lab.first()).exit, 0);
    assert_eq!(versions(&target).len(), all);
    // It did not see this checkout, as when the first run of the day was in another one.
    let look = lab.home().join("cache/.last-look");
    let mut day: Value = serde_json::from_slice(&fs::read(&look).expect("the look")).expect("JSON");
    assert_eq!(day["checkouts"], serde_json::json!([lab.first()]));
    day["checkouts"] = serde_json::json!([]);
    fs::write(&look, day.to_string()).expect("a look elsewhere");
    assert_eq!(lab.run(lab.first()).exit, 0);
    assert_eq!(versions(&target).len(), 8);
}

#[test]
fn a_run_or_a_gate_that_failed_still_fails_and_says_nothing_more_in_json() {
    let Some((lab, target)) = with_old_builds() else {
        return;
    };
    Lab::give(lab.first(), 1, 2);
    let gate = [
        "gate",
        "--test-target",
        "app",
        "--no-cache",
        "--max-memory",
        "4GiB",
    ];
    for words in [&RUN[..], &gate] {
        plant(&target);
        a_day_later(&lab, &target);
        let failed = lab.report(lab.first(), words);
        assert_eq!((failed.exit, failed.stderr.as_str()), (1, ""), "{failed:?}");
        assert_eq!(versions(&target).len(), 8);
    }
}

#[test]
fn switched_off_old_builds_go_only_with_a_prune() {
    let Some((lab, target)) = with_old_builds() else {
        return;
    };
    let root = lab.first();
    let config = lab.home().join("fastgate.toml");
    let before = fs::read_to_string(&config).unwrap_or_default();
    let off = "\n[retention]\nold-builds-after-days = 0\n";
    fs::write(&config, before + off).expect("the global config");
    assert_eq!(lab.run(root).exit, 0);
    let row = |doc: &Value| doc["incremental_builds"][0].clone();
    let status = lab.report(root, &["cache", "status"]);
    conforms(&lab.sample, &["cache", "status"], &status.doc);
    let old = row(&status.doc)["old_versions"].as_u64().expect("a count");
    assert!(old > 0, "{status:?}");
    for words in [&["cache", "prune"][..], &["cache", "prune", "--apply"]] {
        assert_eq!(versions(&target).len() as u64, 8 + old);
        let report = lab.report(root, words);
        conforms(&lab.sample, &words[..2], &report.doc);
        assert_eq!(row(&report.doc)["versions"], old, "{report:?}");
        assert_eq!(row(&report.doc)["bytes"], old * 5, "{report:?}");
    }
    assert_eq!(versions(&target).len(), 8);
}

#[test]
fn in_a_lane_each_checkout_keeps_its_own_newest_builds() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    let build = lab.lanes().join("1/build");
    lab.run(a).built_in(1, 0);
    let of_a = versions(&build);
    lab.run(&b).built_in(1, 0);
    // The first checkout was not built for longer than any of the other one's versions.
    for version in &of_a {
        let version = build.join("debug/incremental").join(version);
        for session in fs::read_dir(&version).expect("sessions") {
            aged(&session.expect("a session").path(), 24 * 30);
        }
        aged(&version, 24 * 30);
    }
    plant(&build);
    a_day_later(&lab, &lab.lanes().join("1"));
    lab.run(&b).built_in(1, 0);
    let left = versions(&build);
    assert!(of_a.is_subset(&left), "{of_a:?} {left:?}");
    assert_eq!(left.len(), of_a.len() + 8);
    let outside = lab.outside_builds();
    lab.run(a).built_in(1, 0);
    assert_eq!(lab.outside_builds(), outside);
}
