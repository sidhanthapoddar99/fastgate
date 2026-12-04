//! The cgroups above a run bound its memory: each is read again at every look, a limit set on one
//! after a run asked still counts the runs under it, and one lowered below the ask, or that cannot
//! be read, ends the wait.

use fastgate_diag::codes::queue as code;
use fastgate_queue::machine::Machine;
use fastgate_queue::model::Amount;
use fastgate_queue::{
    Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;

/// A cgroup folder of the test's own, with `max` as its limit and nothing used under it.
fn cgroup(dir: &Path, max: &str) -> PathBuf {
    let cg = dir.join("cg");
    std::fs::create_dir_all(&cg).expect("folder");
    std::fs::write(cg.join("memory.max"), format!("{max}\n")).expect("max");
    std::fs::write(cg.join("memory.current"), "0\n").expect("current");
    std::fs::write(cg.join("memory.stat"), "anon 0\ninactive_file 0\n").expect("stat");
    cg
}

fn queue(dir: &Path, cg: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        memory_floor: Amount::Count(GIB),
        disk_floor: Amount::Count(0),
        sweep_all_incremental: false,
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    q.cgroups = vec![cg.to_path_buf()];
    q
}

fn request(run: &str, threads: u32, memory: u64) -> Request {
    Request {
        run: RunId::new(run).expect("id"),
        project: run.into(),
        worktree: "/w".into(),
        target: "t".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: threads,
            threads_max: threads,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: Cap::default(),
    }
}

#[test]
fn a_limit_set_after_a_run_asked_still_counts_that_run() {
    let dir = tempfile::tempdir().expect("temp");
    let cg = cgroup(dir.path(), "max");
    let q = queue(dir.path(), &cg);
    let _first = q
        .admit(request("a", 1, 6 * GIB), Wait::No, &mut |_| {})
        .expect("no limit yet");
    std::fs::write(cg.join("memory.max"), format!("{}\n", 8 * GIB)).expect("a limit now");
    let d = q
        .admit(request("b", 1, 6 * GIB), Wait::No, &mut |_| {})
        .expect_err("6 GiB of the 8 are the first run's");
    assert_eq!(d.code.id, code::WOULD_WAIT.id, "{}", d.cause);
}

/// Starts a waiter for 2 GiB behind a run that holds the threads, then runs `change` on the
/// cgroup, and returns how the waiter ended.
fn wait_then(change: impl FnOnce(&Path)) -> fastgate_diag::Diagnostic {
    let dir = tempfile::tempdir().expect("temp");
    let cg = cgroup(dir.path(), &(8 * GIB).to_string());
    let q = queue(dir.path(), &cg);
    let _blocker = q
        .admit(request("x", 6, GIB), Wait::No, &mut |_| {})
        .expect("the blocker");
    let waiter = {
        let q = q.clone();
        std::thread::spawn(move || {
            let wait = Wait::Yes {
                poll: Duration::from_millis(20),
            };
            q.admit(request("w", 6, 2 * GIB), wait, &mut |_| {})
                .map(drop)
        })
    };
    std::thread::sleep(Duration::from_millis(300));
    assert!(!waiter.is_finished(), "the waiter waits for threads");
    change(&cg);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !waiter.is_finished() {
        assert!(std::time::Instant::now() < end, "the waiter still waits");
        std::thread::sleep(Duration::from_millis(20));
    }
    *waiter.join().expect("joins").expect_err("it never starts")
}

#[test]
fn a_limit_lowered_below_a_waiting_ask_ends_the_wait() {
    let d = wait_then(|cg| {
        // A real cgroup exposes a complete limit value to each concurrent reader.
        let _ =
            fastgate_store::atomic::write(&cg.join("memory.max"), format!("{GIB}\n").as_bytes())
                .expect("publish the lowered limit");
    });
    assert_eq!(d.code.id, code::NEVER_FITS.id, "{}", d.cause);
}

#[test]
fn a_limit_that_can_no_longer_be_read_ends_the_wait_with_exit_3() {
    let d = wait_then(|cg| {
        std::fs::remove_file(cg.join("memory.current")).expect("removed");
    });
    assert_eq!(d.code.id, code::MACHINE_UNREADABLE.id, "{}", d.cause);
}

#[test]
fn a_job_waits_for_shared_room_until_its_deadline_and_leaves_no_ticket() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path(), &cgroup(dir.path(), "max"));
    let _blocker = q
        .admit(request("blocker", 6, GIB), Wait::No, &mut |_| {})
        .expect("blocker");
    let waiting = request("job", 6, GIB);
    let id = waiting.run.clone();
    let mut reported = false;
    let deadline = Instant::now() + Duration::from_secs(1);
    let ended = q
        .admit(waiting, Wait::Until(deadline), &mut |_| reported = true)
        .expect_err("no grant before deadline");

    assert!(reported, "the job must wait when it does not fit");
    assert!(Instant::now() >= deadline);
    assert_eq!(ended.code.id, code::COMMAND_NOT_RUN.id, "{}", ended.cause);
    assert!(q.store.state(&id).expect("read state").is_none());
}

#[test]
fn the_admission_lock_cannot_extend_a_jobs_deadline() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path(), &cgroup(dir.path(), "max"));
    let lock = q.store.admission().expect("another holder");
    let deadline = Instant::now() + Duration::from_millis(100);
    let waiting = request("job", 1, GIB);
    let ended = q
        .admit(waiting, Wait::Until(deadline), &mut |_| {
            panic!("no ticket can be written")
        })
        .expect_err("the lock outlasted the deadline");

    lock.release().expect("release the lock");
    assert_eq!(ended.code.id, code::COMMAND_NOT_RUN.id, "{}", ended.cause);
    assert!(ended.cause.contains("admission deadline"));
}
