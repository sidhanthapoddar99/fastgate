//! The queue's store keeps working while the shared bounded-read pools are stalled.

use fastgate_base::bounded_io::testing::queue_read;
use fastgate_base::bounded_io::{READ_TIMEOUT, with_deadline, within, write_before};
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::io_pool::{WORKER_BACKLOG, WORKER_THREADS};
use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn a_full_reader_queue_preserves_concurrent_peak_samples() {
    // Saturate only this fixture's process-wide pool. Other tests keep their own readers.
    const CHILD: &str = "FG_READER_LOAD_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().expect("test program"))
            .args([
                "--exact",
                "pool_tests::a_full_reader_queue_preserves_concurrent_peak_samples",
            ])
            .env(CHILD, "1")
            .output()
            .expect("isolated reader fixture");
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let dir = tempfile::tempdir().expect("private store");
    let store = crate::Store::at(dir.path()).expect("store");
    use fastgate_schedule::model::Class;
    let release = Arc::new(std::sync::Barrier::new(WORKER_THREADS + 1));
    let (ready, started) = mpsc::sync_channel(WORKER_THREADS);
    for _ in 0..WORKER_THREADS {
        let (blocked, ready) = (Arc::clone(&release), ready.clone());
        queue_read(Box::new(move || {
            ready.send(()).expect("started receiver");
            blocked.wait();
        }))
        .expect("occupy a reader");
    }
    for _ in 0..WORKER_THREADS {
        started.recv_timeout(READ_TIMEOUT).expect("reader occupied");
    }
    for _ in 0..WORKER_BACKLOG {
        queue_read(Box::new(|| {})).expect("fill the queue");
    }
    let ready = std::sync::Barrier::new(5);
    std::thread::scope(|scope| {
        let (ready, store) = (&ready, &store);
        let writers: Vec<_> = (1..=4u64)
            .map(|peak| {
                scope.spawn(move || {
                    ready.wait();
                    store.record_run(
                        "project",
                        "target",
                        Class::Suite,
                        crate::history::Measured {
                            at_ms: peak,
                            peak: peak << 20,
                            cpu_usec: None,
                            wall_ms: 1,
                        },
                    )
                })
            })
            .collect();
        ready.wait();
        let expired = within(Some(Instant::now() + Duration::from_millis(100)), || {
            with_deadline(|| -> io::Result<()> {
                panic!("a read past the deadline must never start")
            })
        });
        release.wait();
        for writer in writers {
            writer
                .join()
                .expect("writer")
                .expect("save peak despite the full reader queue");
        }
        assert_eq!(
            expired.expect_err("the queue stayed full").kind(),
            io::ErrorKind::TimedOut
        );
    });
    let history = store
        .estimate("project", "target", Class::Suite)
        .expect("read saved samples")
        .expect("history");
    assert_eq!(history.runs, 4);
    assert_eq!(history.memory, 7 << 20, "4 MiB peak plus 3 MiB spread");
}

#[test]
fn blocked_writers_keep_owned_cgroup_probes_available() {
    let _serial = crate::stalls::serial();
    let dir = tempfile::tempdir().expect("fixture cgroup");
    std::fs::write(dir.path().join("cgroup.events"), "populated 0\n").unwrap();
    let stat = rustix::fs::stat(dir.path()).unwrap();
    let ownership = crate::scope::SliceOwnership::Owned {
        device: stat.st_dev,
        inode: stat.st_ino,
        invocation: "fixture".into(),
    };
    let mut held = Vec::new();
    let mut callers = Vec::new();
    for _ in 0..WORKER_THREADS {
        let (seen, caller, release) = withheld_write();
        seen.recv_timeout(READ_TIMEOUT).expect("writer occupied");
        callers.push(caller);
        held.push(release);
    }
    for caller in callers {
        assert_eq!(
            caller.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
    assert_eq!(
        fastgate_exec::isolation::systemd::lease::presence::owned(dir.path(), &ownership),
        crate::store::Presence::Retiring
    );
    std::fs::remove_file(dir.path().join("cgroup.events")).unwrap();
    std::fs::remove_dir(dir.path()).unwrap();
    assert_eq!(
        fastgate_exec::isolation::systemd::lease::presence::owned(dir.path(), &ownership),
        crate::store::Presence::Absent
    );
    for release in held {
        release.send(()).expect("the writes are still held");
    }
}

fn withheld_write() -> (
    mpsc::Receiver<()>,
    std::thread::JoinHandle<io::Result<()>>,
    mpsc::Sender<()>,
) {
    let (entered, seen) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let caller = std::thread::spawn(move || {
        write_before(
            MonotonicDeadline::after(Duration::from_millis(450)).unwrap(),
            move || {
                entered.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)
            },
        )
    });
    (seen, caller, release)
}
