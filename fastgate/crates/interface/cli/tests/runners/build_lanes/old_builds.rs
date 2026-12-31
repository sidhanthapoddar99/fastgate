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
    crate::common::looks::a_day_later(&lab.home());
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
    let look = lab.home().join("cleanup/last-look.json");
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
        "app.unit",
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
    lab.settings("reserve:\n  disk-floor: 0KiB\nretention:\n  old-builds-after-days: 0\n");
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
fn in_a_lane_all_checkouts_keep_their_versions_during_the_first_five_building_days() {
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
    let planted = versions(&build);
    a_day_later(&lab, &lab.lanes().join("1"));
    lab.run(&b).built_in(1, 0);
    let left = versions(&build);
    assert!(of_a.is_subset(&left), "{of_a:?} {left:?}");
    assert_eq!(left, planted);
    let outside = lab.outside_builds();
    lab.run(a).built_in(1, 0);
    assert_eq!(lab.outside_builds(), outside);
}

/// Calendar time alone never advances a lane. Move the saved calendar
/// back instead of making the test wait for the next building day.
fn previous_building_day(path: &Path) -> Value {
    let mut days: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    days["calendar"] = Value::from(days["calendar"].as_u64().unwrap() - 1);
    fs::write(path, days.to_string()).unwrap();
    days
}

#[test]
fn building_days_keep_two_checkouts_and_refresh_a_fresh_only_build() {
    let Some(lab) = Lab::new() else { return };
    let a = lab.first();
    let b = lab.checkout("b", 2);
    let lane = lab.lanes().join("1");
    let path = lane.join("building-days.json");
    lab.run(a).built_in(1, 0);
    let first = previous_building_day(&path);
    let units = first["units"].as_object().unwrap();
    assert!(!units.is_empty());
    assert!(
        units
            .keys()
            .any(|key| lane.join("build").join(key).join("run").is_dir())
    );
    lab.run(&b).built_in(1, 0);
    let second = previous_building_day(&path);
    assert_eq!(second["day"], 2);
    assert!(units.keys().any(|key| second["units"][key][0] == 1));
    let outside = lab.outside_builds();
    lab.run(a).built_in(1, 0);
    let kept = fs::read(&path).unwrap();
    let fresh: Value = serde_json::from_slice(&kept).unwrap();
    assert_eq!(fresh["day"], 2);
    assert!(
        units.keys().all(|key| fresh["units"][key][0] == 2),
        "{fresh}"
    );
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(120);
    File::open(&path).unwrap().set_modified(old).unwrap();
    lab.run(a).built_in(1, 0);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
    assert_eq!(lab.outside_builds(), outside);
}

#[test]
fn a_run_limits_plain_cargo_builds_and_warns_only_once_without_rebuilding_a_dependency() {
    let Some(lab) = Lab::silent() else { return };
    let root = lab.first();
    let manifest = root.join("app/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str("\n[features]\none = []\ntwo = []\n");
    fs::write(manifest, text).unwrap();
    let units = root.join("target/debug/build/app");
    let names = || {
        fs::read_dir(&units)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<BTreeSet<_>>()
    };
    lab.cargo(root, &["build", "--lib", "--features", "one"]);
    let first = names();
    lab.cargo(root, &["build", "--lib", "--features", "two"]);
    let second = names();
    assert!(first.is_subset(&second) && first.len() < second.len());
    lab.settings(
        "reserve: {disk-floor: 0KiB}\nretention: {checkout-builds: 1, old-builds-after-days: 0}\n",
    );
    let run = || lab.text(root, &RUN).output().unwrap();
    let result = run();
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(
        result.status.success()
            && said.contains("Still above the limit")
            && said.contains("cargo clean --workspace"),
        "{result:?}"
    );
    assert!(first.is_disjoint(&names()));
    let again = run();
    assert!(
        again.status.success()
            && !String::from_utf8_lossy(&again.stderr).contains("cargo clean --workspace")
    );
    let before = lab.outside_builds();
    lab.cargo(root, &["build", "--lib", "--features", "one"]);
    assert_eq!(lab.outside_builds(), before);
    assert!(first.is_subset(&names()));
}
