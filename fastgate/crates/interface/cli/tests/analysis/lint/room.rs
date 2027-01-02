use super::{RUFF, code, common, fixture, fs};
use crate::common::{FIXED_QUEUE, busy};
use serde_json::Value;
use std::time::{Duration, Instant};

/// A unit's time is its tool's own. What a start waited until the machine had room is told apart.
#[test]
fn a_units_time_leaves_out_what_its_starts_waited_for_room() {
    if common::guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let mark = |name: &str| sample.home.path().join(name);
    let (held, go) = (mark("held"), mark("go"));
    // The call that lists the files ends when the test says so, and the check starts after it.
    let lists = "case \"$*\" in *--show-files*) ";
    let holds = format!(
        "{lists}touch '{}'; until [ -e '{}' ]; do sleep 0.02; done; ",
        held.display(),
        go.display()
    );
    let ruff = RUFF.replace(lists, &holds);
    assert_ne!(ruff, RUFF);
    fs::write(root.join("app/ruff"), ruff).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();

    let began = Instant::now();
    let mut run = busy::piped(
        sample
            .command()
            .args(["run", "--only", "lint", "--delta", "HEAD", "--json"])
            .envs([FIXED_QUEUE]),
    );
    busy::until_beside(&mut run, "the unit lists its files", || held.exists());
    let lease = sample.running_lease();
    let floor = sample.keep_free(&lease, "floor", u64::MAX);
    fs::write(go, "").unwrap();
    std::thread::sleep(Duration::from_millis(1_500));
    sample.keep_free(&lease, "floor", floor);
    let out = run.wait_with_output().expect("the check ends");
    let took = fastgate_base::time::millis(began.elapsed());

    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{doc}");
    common::conforms(&sample, &["run"], &doc);
    let unit = &doc["targets"][0];
    let wait = &unit["start_wait"];
    let why = wait["why"].as_str().expect("what the machine lacked");
    assert!(why.contains("below the memory floor of"), "{unit}");
    let waited = wait["waited_ms"].as_u64().expect("a wait");
    assert!(waited >= 1_000, "{unit}");
    let own = unit["wall_ms"].as_u64().expect("the unit's time");
    assert!(own + waited <= took, "{took} ms in all: {unit}");
}
