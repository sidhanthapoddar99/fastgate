//! A long-lived producer can orphan many descendants while its owner still needs exit statuses.

use fastgate_base::reaper;
use fastgate_exec::isolation::group::reaper::Reaper;
use rustix::io::Errno;
use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const ORPHANS: usize = 1000;
const OBSERVE: WaitIdOptions = WaitIdOptions::EXITED
    .union(WaitIdOptions::NOHANG)
    .union(WaitIdOptions::NOWAIT);

#[test]
fn adopted_children_are_reaped_while_the_producer_and_its_waiters_are_live() {
    super::capture_fallback::in_fallback(
        "reaper::adopted_children_are_reaped_while_the_producer_and_its_waiters_are_live",
        |_| {
            let _watch = Reaper::start().expect("reaper");
            let mut helper = reaper::spawn(Command::new("/bin/sh").args(["-c", "exit 17"]))
                .expect("registered helper");
            let (mut producer, children) = start_producer();
            wait_until_reaped(&children);
            assert!(producer.try_wait().expect("producer status").is_none());
            let observed = waitid(WaitId::Pid(Pid::from_child(&helper)), OBSERVE)
                .expect("helper status still belongs to its caller")
                .expect("helper has exited");
            assert_eq!(observed.exit_status(), Some(17));
            assert_eq!(helper.wait().expect("reap helper").code(), Some(17));
            writeln!(producer.stdin.take().expect("producer release")).expect("release producer");
            assert_eq!(producer.wait().expect("reap producer").code(), Some(23));
        },
    );
}

fn start_producer() -> (Child, Vec<Pid>) {
    let script = r#"
import os
import sys

children = []
for index in range(int(sys.argv[1])):
    read, write = os.pipe()
    parent = os.fork()
    if parent == 0:
        os.close(read)
        orphan = os.fork()
        if orphan == 0:
            if index % 2:
                os.setsid()
            os._exit(0)
        os.write(write, str(orphan).encode())
        os._exit(0)
    os.close(write)
    os.waitpid(parent, 0)
    children.append(os.read(read, 32).decode())
    os.close(read)
print(' '.join(children), flush=True)
sys.stdin.readline()
sys.exit(23)
"#;
    let mut producer = reaper::spawn(
        Command::new("/usr/bin/python3")
            .args(["-c", script, &ORPHANS.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped()),
    )
    .expect("registered producer");
    let mut line = String::new();
    BufReader::new(producer.stdout.take().expect("orphan IDs"))
        .read_line(&mut line)
        .expect("producer forked the orphans");
    let children: Vec<_> = line
        .split_whitespace()
        .map(|raw| Pid::from_raw(raw.parse().expect("PID")).expect("positive PID"))
        .collect();
    assert_eq!(children.len(), ORPHANS);
    (producer, children)
}

fn wait_until_reaped(children: &[Pid]) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let left = children
            .iter()
            .filter(|&&pid| !matches!(waitid(WaitId::Pid(pid), OBSERVE), Err(Errno::CHILD)))
            .count();
        if left == 0 {
            return;
        }
        assert!(
            Instant::now() < end,
            "{left} adopted children still waitable"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
