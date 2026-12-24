//! When a project gets one more lane, and when it loses one again.

use super::{Lab, RUN, Report, release, until, write};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

const HOUR_MS: u64 = 60 * 60 * 1000;

impl Lab {
    /// Lane 1 was filled a day ago, which took ten minutes, and `waits` is what runs waited for it
    /// since, each by when it began and ended so many milliseconds ago.
    fn waited(&self, waits: &[(u64, u64)]) {
        self.patience(Duration::from_secs(600));
        let cold = fs::File::options()
            .append(true)
            .open(self.lanes().join("1/cold.json"));
        let day_ago = SystemTime::now() - Duration::from_millis(24 * HOUR_MS);
        cold.expect("a record").set_modified(day_ago).expect("time");
        let now = fastgate_base::time::now_ms();
        let waits: Vec<_> = waits.iter().map(|(a, b)| (now - a, now - b)).collect();
        write(&self.lanes(), "1/waits.json", &json!(waits).to_string());
    }

    /// The waits that lane 1 keeps.
    fn waits(&self) -> Vec<(u64, u64)> {
        let text = fs::read(self.lanes().join("1/waits.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }
}

/// Starts `run` on a disk that has the bytes left which the file `left` says. Its stderr goes to `log`.
fn on_a_disk(mut run: Command, left: &Path, log: &Path) -> Child {
    run.env("FG_TEST_DISK_LEFT", left).stdout(Stdio::piped());
    run.stderr(fs::File::create(log).expect("log"));
    run.spawn().expect("fastgate")
}

/// None of the runs waited as long as a first fill takes, and one that does not wait at all fills
/// the next lane.
#[test]
fn the_waits_of_several_runs_together_bring_one_more_lane() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.run(&b).built_in(1, 0);
    lab.waited(&[(9 * HOUR_MS, 9 * HOUR_MS - 300_000)]);
    let holder = lab.hold(a);
    let log = lab.more.path().join("stderr");
    let waits = on_a_disk(lab.command(&b, &RUN), &lab.more.path().join("none"), &log);
    let waiting = || fs::read_to_string(&log).is_ok_and(|text| text.contains("has build lane"));
    until("the wait", waiting);
    release(a, holder);
    Report::from(&waits.wait_with_output().expect("fastgate")).built_in(1, 0);
    assert_eq!(lab.numbers(), [1]);
    // The run that waited says so for the ones after it.
    let kept = lab.waits();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept[1].1 > kept[1].0, "{kept:?}");
    lab.waited(&[
        (9 * HOUR_MS, 9 * HOUR_MS - 300_000),
        (2 * HOUR_MS, 2 * HOUR_MS - 300_000),
    ]);
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    release(a, holder);
}

/// A build folder that fills the disk would stop every run of the machine.
#[test]
fn one_more_lane_comes_only_when_the_disk_has_room_for_it() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.waited(&[(9 * HOUR_MS, 8 * HOUR_MS)]);
    let (left, log) = (lab.more.path().join("left"), lab.more.path().join("stderr"));
    let lanes = lab.lanes().display().to_string();
    fs::write(&left, format!("1048576 {lanes}")).expect("left");
    let holder = lab.hold(a);
    let mut waits = on_a_disk(lab.command(&b, &RUN), &left, &log);
    let waiting = || fs::read_to_string(&log).is_ok_and(|text| text.contains("has build lane"));
    until("the wait", waiting);
    // It looks at the disk each second.
    std::thread::sleep(Duration::from_secs(3));
    assert!(waits.try_wait().expect("the run").is_none());
    assert_eq!(lab.numbers(), [1]);
    fs::write(&left, format!("{} {lanes}", 50_u64 << 30)).expect("left");
    Report::from(&waits.wait_with_output().expect("fastgate")).built_in(2, 0);
    release(a, holder);
}

/// A run that the disk would stop is worth more than a warm build, when nothing else is left to go.
#[test]
fn a_nearly_full_disk_takes_the_lanes_too_and_the_run_begins_a_new_one() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    release(a, holder);
    lab.run(&b).built_in(2, 0);
    let config = lab.home().join("fastgate.toml");
    let text = fs::read_to_string(&config).expect("the home's config");
    assert!(text.contains("disk-floor = '0KiB'"), "{text}");
    fs::write(&config, text.replace("'0KiB'", "'2MiB'")).expect("a floor");
    // The larger lane goes first. The other one holds the file that says how little is left, so the
    // disk has room once both are gone.
    fs::write(lab.lanes().join("1/large"), vec![1; 16 << 20]).expect("a large file");
    let left = write(&lab.lanes(), "2/left", "1048576");
    let out = lab.text(&b, &RUN).env("FG_TEST_DISK_LEFT", left).output();
    let out = out.expect("fastgate");
    assert!(out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    let line = "removed the 2 build folders that were unused longest (";
    assert!(said.contains(line), "{said}");
    lab.run(&b).built_in(1, 0);
}

/// In a lane that a checkout does not know, its own crates are all built again.
#[test]
fn a_checkout_goes_back_to_the_lane_that_it_used_last() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.run(&b).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    release(a, holder);
    // Both know lane 1, and the other one used it last.
    lab.run(a).built_in(1, 0);
    lab.run(&b).built_in(2, 0);
    lab.run(a).built_in(1, 0);
}

/// This one filled the lane, so nobody knows what its own crates take, and a move costs as much as
/// a fill.
#[test]
fn a_checkout_waits_for_the_lane_that_has_its_crates() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    release(a, holder);
    lab.run(a).built_in(1, 0);
    let c = lab.checkout("c", 3);
    lab.run(&c).built_in(1, 0);
    lab.waited(&[]);
    let holder = lab.hold(&c);
    let log = lab.more.path().join("stderr");
    let mut waits = on_a_disk(lab.command(a, &RUN), &lab.more.path().join("none"), &log);
    let waiting = || fs::read_to_string(&log).is_ok_and(|text| text.contains("has build lane 1"));
    until("the wait", waiting);
    // It looks at the waits each second.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        waits.try_wait().expect("the run").is_none(),
        "lane 2 is free"
    );
    lab.patience(Duration::from_millis(1));
    Report::from(&waits.wait_with_output().expect("fastgate")).built_in(2, 0);
    release(&c, holder);
}

/// Its tests can take far longer than its own crates, so it does not wait as long as a fill takes.
#[test]
fn a_checkout_moves_to_a_free_lane_when_its_own_crates_are_soon_built() {
    let Some(lab) = Lab::new() else { return };
    let (a, b, c) = (lab.first(), lab.checkout("b", 2), lab.checkout("c", 3));
    lab.run(a).built_in(1, 0);
    lab.run(&b).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&c).built_in(2, 0);
    lab.waited(&[]);
    let began = std::time::Instant::now();
    lab.run(&b).built_in(2, 0);
    assert!(began.elapsed() < Duration::from_secs(300));
    release(a, holder);
}
