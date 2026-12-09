use super::*;
use std::process::{Command, Stdio};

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
    let child = spawn("i=0; while [ $i -lt 100 ]; do echo line $i; i=$((i+1)); done");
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
        super::super::owned::reap(c).expect("reap");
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
    let child = spawn("i=0; while [ $i -lt 30 ]; do echo line $i; i=$((i+1)); done");
    let limits = Limits {
        cap: Some(Duration::from_secs(2)),
        grace: Duration::from_millis(100),
    };
    let mut lines = 0;
    let mut killed = false;
    let d = wait(
        child,
        &limits,
        Instant::now(),
        &mut |_| {
            lines += 1;
            std::thread::sleep(Duration::from_millis(20));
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
    assert!(d.wall.expect("exit time") < Duration::from_millis(500));
    if let Some(c) = d.child {
        super::super::owned::reap(c).expect("reap");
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
        status: Ok(ChildStatus::Exited(0)),
        at: started,
        child,
    })));
    let mut loop_ = Loop {
        rx,
        slot,
        open: 2,
        pipes: Arc::new(Mutex::new(pipes)),
        started,
        exited: None,
        deadline: Some(started + Duration::from_secs(1)),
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
        let child = spawn("exec sleep 60");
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
        let mut child = d.child;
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
            killed_at: None,
            d: Drained::default(),
        };
        assert_eq!(wait.d.termination, Termination::Natural);
        wait.run(
            Duration::ZERO,
            &mut |_| clock.set(cap),
            &mut |_| unreachable!(),
            &mut || exec,
            || clock.get(),
            None,
        );
        assert_eq!(wait.killed_at, Some(cap));
        assert_eq!(wait.deadline, Some(later(cap, AFTER_KILL)));
        assert_eq!(wait.d.termination, expected);
    }
}
