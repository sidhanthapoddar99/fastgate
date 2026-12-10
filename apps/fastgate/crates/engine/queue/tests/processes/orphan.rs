//! A launcher killed with SIGKILL while its run's tree still runs: the next admission claims the
//! orphaned lease, ends its tree and frees its room only once the tree is gone. While the
//! launcher lives, no admission touches the tree.

use super::{helper, id, serial};
use fastgate_diag::codes::queue as code;
use fastgate_queue::TreeState;
use fastgate_queue::machine::procs;
use fastgate_schedule::{Class, Wait};
use std::path::Path;
use std::time::{Duration, Instant};

/// The claim the admission scan keeps for an orphaned lease of run `h`.
fn claim(q: &fastgate_queue::Queue) -> std::path::PathBuf {
    q.store.root().join("cleanup/h.orphan")
}

fn orphan_swept(plain: bool) {
    let dir = tempfile::tempdir().expect("temp");
    let q = helper::queue(dir.path());
    if !plain && (!q.scopes || !fastgate_queue::scope::available()) {
        eprintln!("an orphaned slice: skipped: no user manager here can make units");
        return;
    }
    let mut holder = helper::descendant(dir.path(), 2, plain);
    let proof = holder.gate.ready().duplicate();
    let slice = holder.slice.dir().map(Path::to_path_buf);
    assert_eq!(
        slice.is_none(),
        plain,
        "the fixture uses the asked containment"
    );
    assert_eq!(holder.starter.code(), Some(0), "the starter is gone");
    assert_eq!(q.store.tree(&id("h")).expect("tree"), TreeState::Running);
    // The lease's lock is free and its launcher lives: an admission keeps the room and claims
    // nothing.
    let full = || helper::request("next", "q", Class::Suite, 8);
    let blocked = q
        .admit(full(), Wait::No, &mut |_| {})
        .expect_err("the run's lease holds two threads");
    assert_eq!(blocked.code.id, code::WOULD_WAIT.id);
    assert!(
        !claim(&q).exists(),
        "plain {plain}: a live launcher's lease is claimed"
    );
    assert_eq!(
        procs::exited_within(&proof.payload, Duration::ZERO),
        Ok(false),
        "plain {plain}: a supervised tree is not touched"
    );

    proof.kill_launcher();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        procs::exited_within(&proof.payload, Duration::ZERO),
        Ok(false),
        "plain {plain}: the tree runs on after its launcher is killed"
    );
    let started = Instant::now();
    let _lease = q
        .admit(
            full(),
            Wait::Until(Instant::now() + Duration::from_secs(30)),
            &mut |_| {},
        )
        .expect("the room comes back once the tree is gone");
    assert_eq!(
        procs::exited_within(&proof.payload, Duration::ZERO),
        Ok(true),
        "plain {plain}: the room came back while the tree ran"
    );
    if let Some(dir) = &slice {
        assert!(
            !dir.try_exists().expect("inspect the slice"),
            "the room came back while the slice was linked"
        );
    }
    assert!(!claim(&q).exists(), "plain {plain}: the claim is cleared");
    eprintln!(
        "plain {plain}: the room came back {} ms after the launcher was killed",
        started.elapsed().as_millis()
    );
}

#[test]
fn an_orphaned_slice_is_ended_before_its_room_comes_back() {
    let _one = serial();
    orphan_swept(false);
}

#[test]
fn an_orphaned_process_group_is_ended_before_its_room_comes_back() {
    let _one = serial();
    orphan_swept(true);
}
