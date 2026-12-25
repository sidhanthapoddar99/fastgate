//! The machine's memory runs low while a launch record cannot be read, or while the decision cannot
//! be written. One run is stopped, as ever, and never the run of each launcher that looks.

use super::*;
use std::os::unix::fs::PermissionsExt;

/// The queue's folder takes no new file while this lives, as on a full disk. Files that are there
/// already, the admission lock among them, still open.
struct Full(PathBuf);

impl Full {
    fn new(store: &Store) -> Self {
        Self::mode(store.root(), 0o500);
        Self(store.root().to_path_buf())
    }

    fn mode(root: &Path, bits: u32) {
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(bits)).expect("mode");
    }
}

impl Drop for Full {
    fn drop(&mut self) {
        Self::mode(&self.0, 0o700);
    }
}

fn damage(store: &Store, run: &Registration) {
    std::fs::write(store.launch_path(&run.run), "{").expect("damage the launch record");
}

/// The runs, of `all`, whose launcher is told to stop its own when each looks once, in this order.
fn told<'a>(store: &Store, watch: &Watch, all: &[&'a Registration]) -> Vec<&'a str> {
    all.iter()
        .filter(|run| {
            let stop = store.memory_stop(run, watch).expect("a look at the memory");
            stop.is_some_and(|why| why.contains(LOW))
        })
        .map(|run| run.run.as_str())
        .collect()
}

#[test]
fn an_unreadable_launch_record_does_not_stop_every_run() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_a, oldest, _) = running(&queue, dir.path(), "oldest");
    let (_b, middle, _) = running(&queue, dir.path(), "middle");
    let (_c, damaged, _) = running(&queue, dir.path(), "damaged");
    damage(&queue.store, &damaged);
    memory(&watch, 512 << 10);
    let all = [&oldest, &middle, &damaged, &oldest];
    assert_eq!(told(&queue.store, &watch, &all), ["middle"]);
}

#[test]
fn a_run_with_an_unreadable_record_can_be_the_one_that_stops_and_then_lets_go() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_a, older, _) = running(&queue, dir.path(), "older");
    let (lease, damaged, _) = running(&queue, dir.path(), "damaged");
    let store = &queue.store;
    damage(store, &damaged);
    memory(&watch, 512 << 10);
    // Its own launcher knows that it runs, so it needs no record to stop it.
    assert_eq!(told(store, &watch, &[&damaged, &older]), ["damaged"]);

    // Its starter is gone and nobody can read what is left. That must not hold every later
    // decision, so the next look can stop another run.
    lease.release().expect("starter gone");
    assert_eq!(told(store, &watch, &[&older]), ["older"]);
}

#[test]
fn a_decision_that_cannot_be_written_stops_one_run_at_a_time() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_a, older, _) = running(&queue, dir.path(), "older");
    let (_b, newer, events) = running(&queue, dir.path(), "newer");
    let store = &queue.store;
    memory(&watch, 512 << 10);
    let _full = Full::new(store);
    let all = [&older, &newer, &older];
    assert_eq!(told(store, &watch, &all), ["newer"]);

    std::fs::write(&events, "populated 0\n").expect("the newer run ended");
    memory(&watch, 100 << 20);
    assert_eq!(told(store, &watch, &all), [""; 0], "memory is back");
    memory(&watch, 512 << 10);
    assert_eq!(told(store, &watch, &[&older]), ["older"]);
}

#[test]
fn an_orphan_is_ended_even_when_the_decision_cannot_be_written() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_a, older, _) = running(&queue, dir.path(), "older");
    let (_b, newer, _) = running(&queue, dir.path(), "newer");
    let store = &queue.store;
    let (mut supervisor, descendant) = supervised_group(store, &newer);
    supervisor.kill().expect("kill owned test child");
    supervisor.wait().expect("reap supervisor");
    memory(&watch, 512 << 10);
    let _full = Full::new(store);
    assert_eq!(told(store, &watch, &[&older]), [""; 0]);
    assert_orphan_stopped(&descendant);
}

#[test]
fn an_unverified_orphan_does_not_hold_the_floor_when_nothing_can_be_written() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_a, older, _) = running(&queue, dir.path(), "older");
    let (lease, orphan, _) = running(&queue, dir.path(), "orphan");
    let store = &queue.store;
    let (mut supervisor, mut member) = unanchored_group(store, &orphan);
    memory(&watch, 512 << 10);
    let elected = told(store, &watch, &[&older]);
    supervisor.kill().expect("kill owned supervisor");
    supervisor.wait().expect("reap supervisor");
    lease.release().expect("release starter");
    let full = Full::new(store);
    let next = told(store, &watch, &[&older]);
    drop(full);
    let _ = member.kill();
    member.wait().expect("reap fixture");
    assert_eq!(elected, [""; 0], "the orphan is elected");
    assert_eq!(next, ["older"]);
}

#[test]
fn an_unreadable_cancel_mark_does_not_stop_every_run() {
    let dir = tempfile::tempdir().expect("fixture");
    let (queue, watch) = queue(dir.path());
    let (_a, older, _) = running(&queue, dir.path(), "older");
    let (_b, newer, _) = running(&queue, dir.path(), "newer");
    let store = &queue.store;
    let other = RunId::new("other").expect("ID");
    std::fs::write(store.cancel_path(&other), "{").expect("damage a mark");
    memory(&watch, 512 << 10);
    assert_eq!(told(store, &watch, &[&older, &newer]), ["newer"]);
}
