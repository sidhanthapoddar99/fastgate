use super::{members, task_of};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Waits until the child `pid` has exited and is not yet reaped.
fn until_exited(pid: u32) {
    let end = Instant::now() + Duration::from_secs(10);
    while !task_of(pid)
        .expect("the child's state reads")
        .is_some_and(|task| task.zombie)
    {
        assert!(Instant::now() < end, "the child {pid} never exited");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_listing_leaves_a_registered_exited_child_with_its_status() {
    let mut child = fastgate_base::reaper::spawn(
        Command::new("/bin/sh")
            .args(["-c", "exit 7"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
    .expect("the child starts");
    until_exited(child.id());
    members(0).expect("the listing reads");
    let status = child
        .try_wait()
        .expect("the child is still this process's to wait for")
        .expect("the child has exited");
    assert_eq!(status.code(), Some(7));
}

#[test]
fn a_listing_reaps_an_exited_child_the_register_does_not_hold() {
    let child = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the child starts");
    let pid = child.id();
    until_exited(pid);
    let end = Instant::now() + Duration::from_secs(10);
    // A concurrent spawn may hold the register, which skips one listing's reaping.
    while task_of(pid).expect("the state reads").is_some() {
        assert!(
            Instant::now() < end,
            "the unregistered child {pid} was never reaped"
        );
        members(0).expect("the listing reads");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(child);
}
