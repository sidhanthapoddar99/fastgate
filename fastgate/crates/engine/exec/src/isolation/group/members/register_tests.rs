use super::{descendants, listed, members, task_of};
use fastgate_base::bounded_io::{READ_TIMEOUT, within_cutoff};
use fastgate_base::deadline::MonotonicDeadline;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Waits until the child `pid` has exited and is not yet reaped.
fn until_exited(pid: u32) {
    let end = Instant::now() + Duration::from_secs(60);
    while !task_of(pid)
        .expect("the child's state reads")
        .is_some_and(|task| task.zombie)
    {
        assert!(Instant::now() < end, "the child {pid} never exited");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until the child `pid` has exited, reaped or not.
fn until_exited_or_reaped(pid: u32) {
    let end = Instant::now() + Duration::from_secs(10);
    while task_of(pid)
        .expect("the child's state reads")
        .is_some_and(|task| !task.zombie)
    {
        assert!(Instant::now() < end, "the child {pid} never exited");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A busy machine can hold a listing of all processes for seconds, so only its caller says when it is late.
#[test]
fn a_listing_has_the_limit_of_the_read_around_it() {
    let over = MonotonicDeadline::after(Duration::ZERO);
    let late = within_cutoff(over, || listed(|path| std::fs::read(path)));
    let late = late.expect_err("nobody waits any more");
    assert!(late.contains("listing deadline elapsed"), "{late}");
    // Longer than one read of a file may take.
    let slow = std::sync::Once::new();
    let read = |path: &std::path::Path| {
        slow.call_once(|| std::thread::sleep(READ_TIMEOUT + Duration::from_millis(100)));
        std::fs::read(path)
    };
    let wait = MonotonicDeadline::after(Duration::from_secs(60));
    within_cutoff(wait, || listed(read)).expect("its caller still waits");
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
    // Another test's listing in this process may reap the child before it is seen as a zombie,
    // which is the behaviour under test, so a child that is already gone also ends the wait.
    until_exited_or_reaped(pid);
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

/// Every way to list this process's tree agrees on what still runs: a program that sleeps, one
/// that is stopped, one a child started in a session of its own, and one whose first thread has
/// ended while another works on, which shows as a zombie. An exited program is in none.
#[test]
fn every_listing_agrees_on_what_still_runs() {
    let first_thread_ends = "import ctypes, platform, threading, time\n\
         threading.Thread(target=time.sleep, args=(60,)).start()\n\
         ctypes.CDLL(None).syscall({'x86_64': 60, 'aarch64': 93}[platform.machine()], 0)";
    let spawn = |program: &str, args: &[&str]| {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        fastgate_base::reaper::spawn(command.stdout(Stdio::piped())).expect("the child starts")
    };
    let mut children = [
        spawn("sleep", &["60"]),
        spawn("sh", &["-c", "kill -STOP $$"]),
        spawn("python3", &["-c", first_thread_ends]),
        spawn("sh", &["-c", "setsid sleep 60 >/dev/null & echo $!; wait"]),
        spawn("true", &[]),
    ];
    until_exited(children[2].id());
    until_exited(children[4].id());
    let mut line = String::new();
    let said = children[3].stdout.take().expect("the child's output");
    std::io::BufRead::read_line(&mut std::io::BufReader::new(said), &mut line).expect("a line");
    let nested: u32 = line.trim().parse().expect("the grandchild's ID");
    let pids = children.each_ref().map(std::process::Child::id);
    let pids = [pids[0], pids[1], pids[2], pids[3], nested, pids[4]];

    let listed = members(0).expect("the listing reads");
    let below = descendants().expect("the listing reads");
    let (live, fault) = crate::isolation::group::tree::leftovers();
    let _ = rustix::process::kill_process(
        rustix::process::Pid::from_raw(nested as i32).expect("an ID"),
        rustix::process::Signal::KILL,
    );
    for child in &mut children {
        let _ = child.kill();
        child.wait().expect("the child is reaped");
    }
    assert_eq!(fault, None);
    let runs = [true, true, true, true, true, false];
    assert_eq!(pids.map(|pid| listed.contains_key(&pid)), runs);
    assert_eq!(pids.map(|pid| below.contains(&pid)), runs);
    assert_eq!(pids.map(|pid| live.iter().any(|l| l.pid == pid)), runs);
}
