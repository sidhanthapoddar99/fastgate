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
        &mut |_| std::thread::sleep(Duration::from_millis(10)),
        &mut |_| {},
        &mut || killed = true,
    );
    assert!(!d.capped && !killed, "it ended long before its cap");
    if let Some(c) = d.child {
        super::super::owned::reap(c);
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
