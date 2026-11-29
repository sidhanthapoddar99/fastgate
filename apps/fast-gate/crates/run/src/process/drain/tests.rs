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
        &mut || killed = true,
    );
    assert!(!d.capped && !killed, "it ended long before its cap");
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
        &mut || killed = true,
    );
    assert_eq!(lines, 30);
    assert!(!killed && !d.leftovers);
    assert!(d.wall.expect("exit time") < Duration::from_millis(500));
    if let Some(c) = d.child {
        super::super::owned::reap(c).expect("reap");
    }
}

#[test]
fn queued_eof_cannot_trigger_a_kill_after_physical_eof() {
    let mut child = spawn("exit 0");
    child.wait().expect("exited");
    let (tx, rx) = mpsc::channel();
    tx.send(Msg::Out("already buffered".into())).expect("line");
    tx.send(Msg::Closed).expect("EOF");
    let started = Instant::now() - Duration::from_secs(2);
    let slot = Arc::new(Mutex::new(Some(Exit {
        code: Ok(Some(0)),
        at: started,
        child,
    })));
    let mut loop_ = Loop {
        rx,
        slot,
        open: 1,
        physical_open: Arc::new(AtomicUsize::new(0)),
        started,
        exited: None,
        deadline: Some(started + Duration::from_secs(1)),
        killed_at: None,
        d: Drained {
            exit: None,
            wall: None,
            capped: false,
            leftovers: false,
            abandoned: false,
            unseen: None,
            unread: None,
            child: None,
        },
    };
    let mut kept = String::new();
    loop_.run(
        Duration::from_millis(1),
        &mut |line| kept.push_str(line),
        &mut |_| {},
        &mut || panic!("buffered output cannot keep a process alive"),
    );
    assert_eq!(kept, "already buffered");
}
