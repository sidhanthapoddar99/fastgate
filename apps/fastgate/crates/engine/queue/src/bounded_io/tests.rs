use super::*;
use fastgate_exec::io_pool::{WORKER_BACKLOG, WORKER_THREADS};
use std::sync::Arc;

#[test]
fn a_full_reader_queue_preserves_concurrent_peak_samples() {
    // Saturate only this fixture's process-wide pool. Other tests keep their own readers.
    const CHILD: &str = "FG_READER_LOAD_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().expect("test program"))
            .args([
                "--exact",
                "bounded_io::tests::a_full_reader_queue_preserves_concurrent_peak_samples",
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
    let readers = readers().expect("pool");
    let release = Arc::new(std::sync::Barrier::new(WORKER_THREADS + 1));
    let (ready, started) = mpsc::sync_channel(WORKER_THREADS);
    for _ in 0..WORKER_THREADS {
        let (blocked, ready) = (Arc::clone(&release), ready.clone());
        readers
            .try_send(Box::new(move || {
                ready.send(()).expect("started receiver");
                blocked.wait();
            }))
            .expect("occupy a reader");
    }
    for _ in 0..WORKER_THREADS {
        started.recv_timeout(READ_TIMEOUT).expect("reader occupied");
    }
    for _ in 0..WORKER_BACKLOG {
        readers.try_send(Box::new(|| {})).expect("fill the queue");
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
    let _serial = stalls::serial();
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
        crate::store::owned_presence(dir.path(), &ownership),
        crate::store::Presence::Retiring
    );
    std::fs::remove_file(dir.path().join("cgroup.events")).unwrap();
    std::fs::remove_dir(dir.path()).unwrap();
    assert_eq!(
        crate::store::owned_presence(dir.path(), &ownership),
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

#[test]
fn stalled_recorder_reads_leave_the_admission_pool_available() {
    let _serial = stalls::serial();
    let (entered, ready) = mpsc::channel();
    let mut stalled = Vec::new();
    for _ in 0..WORKER_THREADS {
        let entered = entered.clone();
        let (release, hold) = mpsc::channel();
        let caller = std::thread::spawn(move || {
            let deadline = MonotonicDeadline::after(Duration::from_secs(10)).unwrap();
            pressure_before(deadline, move || {
                with_deadline(move || {
                    entered.send(()).unwrap();
                    hold.recv_timeout(Duration::from_secs(10))
                        .map_err(io::Error::other)
                })
            })
        });
        stalled.push((release, caller));
        ready
            .recv_timeout(READ_TIMEOUT)
            .expect("recorder worker entered");
    }
    assert_eq!(with_deadline(|| Ok(7)).unwrap(), 7);
    for (release, caller) in stalled {
        release.send(()).unwrap();
        caller.join().unwrap().unwrap();
    }
}

#[test]
fn a_read_does_not_retry_past_its_deadline() {
    struct Interrupted(Instant);
    impl Read for Interrupted {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            if self.0.elapsed() >= Duration::from_millis(100) {
                Ok(0)
            } else {
                Err(io::ErrorKind::Interrupted.into())
            }
        }
    }
    let e = bytes(Interrupted(Instant::now()), 256, Duration::from_millis(10))
        .expect_err("interruptions did not block the caller");
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
}
