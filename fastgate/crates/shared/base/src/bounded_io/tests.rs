use super::*;
use crate::io_pool::{WORKER_BACKLOG, WORKER_THREADS};
use std::sync::{Arc, mpsc};

#[test]
fn a_full_reader_queue_starts_no_late_read_and_keeps_writes_available() {
    // Saturate only this fixture's process-wide pool. Other tests keep their own readers.
    const CHILD: &str = "FG_BASE_READER_LOAD_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().expect("test program"))
            .args([
                "--exact",
                "bounded_io::tests::a_full_reader_queue_starts_no_late_read_and_keeps_writes_available",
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

    let release = Arc::new(std::sync::Barrier::new(WORKER_THREADS + 1));
    let (ready, started) = mpsc::sync_channel(WORKER_THREADS);
    for _ in 0..WORKER_THREADS {
        let (blocked, ready) = (Arc::clone(&release), ready.clone());
        let taken = READERS.offer(Box::new(move || {
            ready.send(()).expect("started receiver");
            blocked.wait();
        }));
        assert!(taken.expect("pool"), "occupy a reader");
    }
    for _ in 0..WORKER_THREADS {
        started.recv_timeout(READ_TIMEOUT).expect("reader occupied");
    }
    for _ in 0..WORKER_BACKLOG {
        let taken = READERS.offer(Box::new(|| {}));
        assert!(taken.expect("pool"), "fill the queue");
    }
    let written = write_before(
        MonotonicDeadline::after(READ_TIMEOUT).expect("write window"),
        || Ok(7),
    );
    let expired = within(Some(Instant::now() + Duration::from_millis(100)), || {
        with_deadline(|| -> io::Result<()> { panic!("a read past the deadline must never start") })
    });
    release.wait();
    assert_eq!(written.expect("the write pool is separate"), 7);
    assert_eq!(
        expired.expect_err("the queue stayed full").to_string(),
        read_timeout().to_string()
    );
}

/// A pool of its own never makes a disk observer wait: what finds no room is refused at once.
#[test]
fn busy_disk_workers_refuse_more_work() {
    let workers = DiskWorkers::default();
    let end = Instant::now() + Duration::from_secs(60);
    let (release, held) = mpsc::channel::<()>();
    let held = Arc::new(std::sync::Mutex::new(held));
    let (ready, started) = mpsc::channel();
    let hold = || {
        let (held, ready) = (Arc::clone(&held), ready.clone());
        move || {
            let _ = ready.send(());
            let _ = held.lock().map(|held| held.recv());
        }
    };
    for _ in 0..WORKER_THREADS {
        workers.submit(end, hold()).expect("occupy a worker");
    }
    for _ in 0..WORKER_THREADS {
        started.recv_timeout(READ_TIMEOUT).expect("worker occupied");
    }
    for _ in 0..WORKER_BACKLOG {
        workers.submit(end, || {}).expect("fill the queue");
    }
    let refused = workers.submit(end, || {}).expect_err("there is no room");
    assert_eq!(refused.to_string(), "disk readers are busy");
    drop(release);
}

#[test]
fn a_read_inside_a_reader_stays_on_it() {
    let inside = with_deadline(|| {
        let outer = std::thread::current().id();
        with_deadline(move || Ok(std::thread::current().id() == outer))
    });
    assert!(inside.expect("nested read"));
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

#[test]
fn a_read_gets_half_of_its_callers_time_within_bounds() {
    let limit = |left| read_limit(Some(Duration::from_secs(left)));
    assert_eq!(
        limit(1),
        READ_TIMEOUT,
        "the caller's own cutoff ends it first"
    );
    assert_eq!(limit(5), Duration::from_millis(2500));
    assert_eq!(limit(90), PATIENCE);
    assert_eq!(read_limit(None), PATIENCE);
}
