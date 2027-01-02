use super::capture_fallback::in_fallback;
use fastgate_exec::process::owned;
use fastgate_exec::process::writes::{Totals, Window, Worker};
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
use nix::unistd::Pid;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};

#[test]
fn simultaneous_writers_cannot_share_one_attributed_counter() {
    // RUSAGE_CHILDREN belongs to the process, so keep other integration cases out of these reads.
    in_fallback(
        "waited_writes::simultaneous_writers_cannot_share_one_attributed_counter",
        check_writer_counters,
    );
}

fn check_writer_counters(directory: &Path) {
    let before = Totals::read(|| None);
    let start = Worker::read().expect("worker accounting");
    let a = Window::open();
    let mut first = writer(directory, "a", "1");
    let b = Window::open();
    let mut second = writer(directory, "b", "8");

    for child in [&mut first, &mut second] {
        child
            .stdin
            .take()
            .expect("writer start pipe")
            .write_all(b"go\n")
            .expect("release writer");
    }
    std::thread::scope(|threads| {
        let first = threads.spawn(|| reap_writer(first));
        let second = threads.spawn(|| reap_writer(second));
        first.join().expect("first writer");
        second.join().expect("second writer");
    });
    for (name, size) in [("a", 4096), ("b", 32768)] {
        let observed = directory.join(name).metadata().expect("writer output");
        assert_eq!(observed.len(), size);
    }
    let reason = Err("another launcher overlapped the waited-child counter");
    assert_eq!(a.bytes(), reason);
    assert_eq!(b.bytes(), reason);
    drop(b);
    assert_eq!(a.bytes(), reason);
    let used = Totals::read(|| None).since(before);
    assert!(used.cpu.is_some_and(|time| !time.is_zero()));
    let both = used.bytes.expect("both writers");
    assert_eq!(Worker::read().unwrap().since(start), Some(both));
    assert!(a.if_exclusive(|| ()).is_none());
    drop(a);
    assert_eq!(Window::open().bytes(), Ok(0));
}

fn writer(directory: &Path, name: &str, blocks: &str) -> Child {
    Command::new("/bin/sh")
        .args([
            "-c",
            "read -r start && dd if=/dev/zero of=\"$1\" bs=4096 count=\"$2\" conv=fdatasync",
            "writer",
            name,
            blocks,
        ])
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start writer")
}

fn reap_writer(child: Child) {
    let id = Id::Pid(Pid::from_raw(child.id() as i32));
    let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT;
    assert!(matches!(waitid(id, flags), Ok(WaitStatus::Exited(_, 0))));
    owned::reap(child).expect("reap writer");
}
