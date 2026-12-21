use super::*;
use nix::unistd::Pid;
use std::process::{Child, Command, Stdio};

fn producer(script: &str) -> Producer {
    Producer::from_child(spawn(script))
}

fn spawn(script: &str) -> Child {
    Command::new("sh")
        .args(["-c", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh starts")
}

#[test]
fn a_child_that_exited_in_time_behind_queued_output_was_not_stopped_at_its_cap() {
    // The child prints and exits at once; reading its lines takes far past its cap.
    let child = producer("i=0; while [ $i -lt 100 ]; do echo line $i; i=$((i+1)); done");
    let limits = Limits {
        cap: Some(Duration::from_millis(300)),
        grace: Duration::from_secs(10),
    };
    let mut killed = false;
    let d = wait(
        child,
        &limits,
        Instant::now(),
        &mut |_| std::thread::sleep(Duration::from_millis(10)),
        &mut |_| {},
        &mut || {
            killed = true;
            true
        },
    )
    .expect("monitors start");
    assert_eq!(d.termination, Termination::Natural);
    assert!(!killed, "it ended long before its cap");
    if let Some(c) = d.child {
        crate::producer::reap(c).expect("reap");
    }
}

#[test]
fn a_limit_too_long_for_the_clock_is_refused_before_anything_starts() {
    let too_long = Limits {
        cap: Some(Duration::MAX),
        grace: Duration::from_secs(10),
    };
    assert!(too_long.check().is_err());
    let fine = Limits {
        cap: Some(Duration::from_secs(3600)),
        grace: Duration::from_secs(10),
    };
    assert!(fine.check().is_ok());
}

#[test]
fn physical_eof_before_the_deadline_keeps_all_queued_output() {
    let child = producer("i=0; while [ $i -lt 30 ]; do echo line $i; i=$((i+1)); done");
    let limits = Limits {
        cap: Some(Duration::from_secs(30)),
        grace: Duration::from_millis(100),
    };
    let mut lines = 0;
    let mut killed = false;
    let started = Instant::now();
    let mut handled = Duration::ZERO;
    let d = wait(
        child,
        &limits,
        started,
        &mut |_| {
            lines += 1;
            std::thread::sleep(Duration::from_millis(20));
            handled = started.elapsed();
        },
        &mut |_| {},
        &mut || {
            killed = true;
            true
        },
    )
    .expect("monitors start");
    assert_eq!(lines, 30);
    assert!(!killed);
    assert_eq!(d.termination, Termination::Natural);
    assert!(
        d.wall.expect("exit time") < handled,
        "the exit is timed before its output was handled"
    );
    if let Some(c) = d.child {
        crate::producer::reap(c).expect("reap");
    }
}

#[test]
fn queued_eof_cannot_trigger_a_kill_after_physical_eof() {
    assert_pipe_grace(Duration::ZERO, false);
}

#[test]
fn queued_eof_after_grace_cannot_hide_late_physical_eof() {
    assert_pipe_grace(Duration::from_millis(2), true);
}

fn assert_pipe_grace(close_after: Duration, late: bool) {
    let mut child = spawn("exit 0");
    child.wait().expect("exited");
    let leader = Producer::from_child(child).leader;
    let (tx, rx) = mpsc::channel();
    tx.send(Msg::Out("already buffered".into())).expect("line");
    tx.send(Msg::Closed).expect("EOF");
    tx.send(Msg::Closed).expect("second EOF");
    let started = Instant::now() - Duration::from_secs(2);
    let mut pipes = Pipes::open(2);
    // The second EOF observed by the clock can acquire the readers' shared lock first.
    pipes.close(started + close_after);
    assert!(!pipes.closed_by(started + close_after));
    pipes.close(started);
    let slot = Arc::new(Mutex::new(Some(Exit {
        status: Ok(Ending::Exited(0)),
        at: started,
        leader,
    })));
    let mut loop_ = Loop {
        rx,
        slot,
        open: 2,
        pipes: Arc::new(Mutex::new(pipes)),
        started,
        exited: None,
        deadline: Some(started + Duration::from_secs(1)),
        stopping_at: None,
        stop_deadline: None,
        killed_at: None,
        d: Drained::default(),
    };
    let mut killed = false;
    let mut kept = String::new();
    loop_.run(
        Duration::from_millis(1),
        &mut |line| kept.push_str(line),
        &mut |_| {},
        &mut || {
            killed = true;
            true
        },
        None,
        Instant::now,
        None,
    );
    assert_eq!(kept, "already buffered");
    assert_eq!(killed, late);
    let expected = if late {
        Termination::PipeGrace
    } else {
        Termination::Natural
    };
    assert_eq!(loop_.d.termination, expected);
}

#[test]
fn each_monitor_start_failure_retires_an_owned_child() {
    for failed in ["stdout", "stderr", "waitpid"] {
        let child = producer("exec sleep 60");
        let pid = Pid::from_raw(child.id() as i32);
        let mut killed = false;
        let d = wait_with(
            child,
            &Limits {
                cap: None,
                grace: Duration::from_secs(1),
            },
            Instant::now(),
            &mut |_| {},
            &mut |_| {},
            &mut || {
                killed = true;
                nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL)
                    .expect("kill owned child");
                false
            },
            &mut |name, run| {
                if name == failed {
                    return Err(io::Error::other("fixture thread limit"));
                }
                std::thread::Builder::new().spawn(run)?;
                Ok(())
            },
        )
        .expect_err("monitor fails before draining");
        let mut child = d.child.into_child();
        if !killed {
            child.kill().expect("clean up the fixture");
        }
        let status = child.wait().expect("reaped");
        assert!(
            killed && !status.success(),
            "the child started before {failed} failed"
        );
        assert!(d.why.contains("fixture thread limit"));
    }
}

#[test]
fn a_cap_distinguishes_startup_from_the_running_workload() {
    for (exec, expected) in [
        (false, Termination::StartupCap),
        (true, Termination::WorkloadCap),
    ] {
        let started = Instant::now();
        let cap = started + Duration::from_secs(45);
        let clock = std::cell::Cell::new(started);
        let (tx, rx) = mpsc::channel();
        tx.send(Msg::Out("advance the clock".to_owned())).unwrap();
        drop(tx);
        let mut wait = Loop {
            rx,
            slot: Arc::new(Mutex::new(None)),
            open: 0,
            pipes: Arc::new(Mutex::new(Pipes::open(0))),
            started,
            exited: None,
            deadline: Some(cap),
            stopping_at: None,
            stop_deadline: None,
            killed_at: None,
            d: Drained::default(),
        };
        assert_eq!(wait.d.termination, Termination::Natural);
        wait.run(
            Duration::ZERO,
            &mut |_| clock.set(cap),
            &mut |_| unreachable!(),
            &mut || exec,
            None,
            || clock.get(),
            None,
        );
        assert_eq!(wait.killed_at, Some(cap));
        assert_eq!(wait.deadline, Some(later(cap, AFTER_KILL)));
        assert_eq!(wait.d.termination, expected);
    }
}

/// The failed kill releases the child, which then exits 0 on its own after its cap.
#[test]
fn a_kill_that_fails_before_the_child_exits_zero_is_never_a_natural_end() {
    let mut child = Command::new("sh")
        .args(["-c", "read release; exit 0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh starts");
    let mut release = child.stdin.take().expect("the release pipe");
    let mut d = capture(
        Producer::from_child(child),
        &Limits {
            cap: Some(Duration::from_millis(100)),
            grace: Duration::ZERO,
        },
        Instant::now(),
        ByteBudget::new(1024),
        &mut || {
            io::Write::write_all(&mut release, b"release\n").expect("release the child");
            false
        },
        None,
    )
    .expect("monitors start");
    assert_eq!(d.exit, Some(0));
    assert_eq!(d.termination, Termination::StartupCap);
    crate::producer::reap(d.child.take().expect("the exited leader")).expect("reap");
}

#[test]
fn a_leader_that_exits_before_its_output_closes_is_timed_at_its_exit_and_drained_to_the_end() {
    let child = producer("(sleep 0.4; echo late) & echo early; exit 0");
    let limits = Limits {
        cap: Some(Duration::from_secs(20)),
        grace: Duration::from_secs(10),
    };
    let mut lines = Vec::new();
    let started = Instant::now();
    let mut last = Duration::ZERO;
    let d = wait(
        child,
        &limits,
        started,
        &mut |line| {
            lines.push(line.trim_end().to_owned());
            last = started.elapsed();
        },
        &mut |_| {},
        &mut || true,
    )
    .expect("monitors start");
    assert_eq!(d.exit, Some(0));
    assert_eq!(d.termination, Termination::Natural);
    assert!(
        d.wall.expect("exit time") < last,
        "the exit is timed when it happened, not when the output closed: {:?}",
        d.wall
    );
    assert_eq!(
        lines,
        ["early", "late"],
        "output after the exit is still read"
    );
    crate::producer::reap(d.child.expect("the exited leader")).expect("reap");
}

/// A stream that gives one line, then ends the way a Windows pipe does.
struct BrokenAfterOneLine(bool);

impl io::Read for BrokenAfterOneLine {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if std::mem::replace(&mut self.0, true) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let line = b"only line\n";
        buf[..line.len()].copy_from_slice(line);
        Ok(line.len())
    }
}

#[test]
fn a_stream_that_ends_in_a_broken_pipe_is_whole_and_not_a_fault() {
    for bounded in [false, true] {
        let mut child = producer("exit 0");
        child.out = Some(Box::new(BrokenAfterOneLine(false)));
        child.err = None;
        let limits = Limits {
            cap: Some(Duration::from_secs(20)),
            grace: Duration::from_secs(10),
        };
        let mut lines = String::new();
        let mut d = if bounded {
            capture(
                child,
                &limits,
                Instant::now(),
                ByteBudget::new(1024),
                &mut || true,
                None,
            )
        } else {
            wait(
                child,
                &limits,
                Instant::now(),
                &mut |line| lines.push_str(line),
                &mut |_| {},
                &mut || true,
            )
        }
        .expect("monitors start");
        assert_eq!(
            d.unread, None,
            "bounded {bounded}: a broken pipe is the end"
        );
        assert_eq!(d.termination, Termination::Natural);
        if bounded {
            assert_eq!(d.take_captured()[0], b"only line\n");
        } else {
            assert_eq!(lines, "only line\n");
        }
        crate::producer::reap(d.child.take().expect("the exited leader")).expect("reap");
    }
}

#[test]
fn a_watched_capture_sees_stderr_as_it_arrives_and_keeps_both_streams_whole() {
    let child = producer("echo first >&2; echo out; sleep 0.4; echo second >&2");
    let limits = Limits {
        cap: Some(Duration::from_secs(30)),
        grace: Duration::from_secs(5),
    };
    type Seen = Vec<(Vec<u8>, Instant)>;
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let into = Arc::clone(&seen);
    let watch: Watch = Arc::new(move |piece: &[u8]| {
        into.lock().unwrap().push((piece.to_vec(), Instant::now()));
    });
    let output = Bounded {
        err: Some(watch),
        ..ByteBudget::new(1024).into()
    };
    let mut d = capture(child, &limits, Instant::now(), output, &mut || true, None)
        .expect("monitors start");
    assert_eq!(d.termination, Termination::Natural);
    let [out, err] = d.take_captured();
    assert_eq!(out, b"out\n", "stdout is captured, never watched");
    assert_eq!(err, b"first\nsecond\n");
    let seen = seen.lock().unwrap();
    let watched: Vec<u8> = seen.iter().flat_map(|(piece, _)| piece.clone()).collect();
    assert_eq!(
        watched, err,
        "the watch saw every stderr byte once, in order"
    );
    let first = seen.first().expect("a first piece").1;
    let last = seen.last().expect("a last piece").1;
    assert!(
        last.duration_since(first) >= Duration::from_millis(300),
        "each piece was shown when it was read, not at the end"
    );
    crate::producer::reap(d.child.take().expect("the exited leader")).expect("reap");
}

#[test]
fn a_polite_stop_ends_on_child_exit_without_waiting_the_full_grace() {
    let child = spawn("exec sleep 30");
    let pid = Pid::from_raw(child.id() as i32);
    let started = Instant::now();
    let limits = Limits {
        cap: Some(Duration::from_secs(30)),
        grace: Duration::from_secs(2),
    };
    let mut hard_killed = false;
    let mut polite_calls = 0;
    let mut d = capture_stoppable(
        Producer::from_child(child),
        &limits,
        started,
        ByteBudget::new(1024),
        &mut || {
            hard_killed = true;
            let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
            true
        },
        Some(Polite {
            grace: Duration::from_secs(10),
            ask: &mut || {
                polite_calls += 1;
                let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM);
                true
            },
        }),
        Some(&mut || Observation::Stop),
    )
    .expect("monitors start");
    assert_eq!(polite_calls, 1);
    assert!(!hard_killed);
    assert_eq!(d.termination, Termination::Stopped);
    assert!(!d.force_killed);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the whole grace"
    );
    crate::producer::reap(d.child.take().expect("the exited leader")).expect("reap");
}

#[test]
fn a_polite_stop_that_expires_or_is_unavailable_escalates_and_stays_stopped() {
    for available in [true, false] {
        let child = spawn("trap '' TERM; exec sleep 30");
        let pid = Pid::from_raw(child.id() as i32);
        let started = Instant::now();
        let limits = Limits {
            cap: Some(Duration::from_secs(30)),
            grace: Duration::from_secs(2),
        };
        // A stop that cannot be asked for must not wait for this one.
        let grace = if available {
            Duration::from_millis(200)
        } else {
            Duration::from_secs(20)
        };
        let mut hard_killed = false;
        let mut d = capture_stoppable(
            Producer::from_child(child),
            &limits,
            started,
            ByteBudget::new(1024),
            &mut || {
                hard_killed = true;
                let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL);
                true
            },
            Some(Polite {
                grace,
                ask: &mut || available,
            }),
            Some(&mut || Observation::Stop),
        )
        .expect("monitors start");
        let elapsed = started.elapsed();
        assert!(hard_killed);
        assert_eq!(d.termination, Termination::Stopped);
        assert!(d.force_killed);
        if available {
            assert!(elapsed >= Duration::from_millis(180), "{elapsed:?}");
        } else {
            assert!(elapsed < grace, "{elapsed:?}");
        }
        crate::producer::reap(d.child.take().expect("the exited leader")).expect("reap");
    }
}

#[test]
fn a_late_leader_exit_during_a_polite_stop_never_pushes_the_outer_stop_deadline_later() {
    let mut child = spawn("exit 0");
    child.wait().expect("exited");
    let leader = Producer::from_child(child).leader;
    let started = Instant::now();
    let stop_grace = Duration::from_secs(12);
    let pipe_grace = Duration::from_secs(2);
    let stop_end = started + stop_grace;
    // Leader exits 100 ms before the 12 s backstop while a helper still holds stdout open.
    let late_exit = stop_end - Duration::from_millis(100);
    let slot = Arc::new(Mutex::new(Some(Exit {
        status: Ok(Ending::Exited(0)),
        at: late_exit,
        leader,
    })));
    let (_tx, rx) = mpsc::channel();
    let mut wait = Loop {
        rx,
        slot,
        open: 1,
        pipes: Arc::new(Mutex::new(Pipes::open(1))),
        started,
        exited: None,
        deadline: Some(stop_end),
        stopping_at: Some(started),
        stop_deadline: Some(stop_end),
        killed_at: None,
        d: Drained::default(),
    };
    assert!(wait.take_exit(pipe_grace, Some(stop_end)));
    assert_eq!(
        wait.deadline,
        Some(stop_end),
        "late exit must keep the outer stop backstop rather than extending it to exit + pipe_grace"
    );
}
