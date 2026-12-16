use super::{Sample, fs, review::hold_target, stdout};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fd::OwnedFd,
    fs::{CWD, Mode, OFlags, mkfifoat},
    process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal},
};
use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::{Child, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn interrupt_exits_after_retirement_when_the_live_writer_is_blocked() {
    interrupt_with_full_stdout("--events", false);
}

#[test]
fn interrupt_exits_after_retirement_when_the_summary_write_is_blocked() {
    interrupt_with_full_stdout("--json", false);
}

#[test]
fn interrupt_exits_when_a_settled_report_is_blocked() {
    interrupt_with_full_stdout("--json", true);
}

fn interrupt_with_full_stdout(mode: &str, settled: bool) {
    let sample = crate::queue::sample();
    let root = sample.dir.path();
    if settled {
        crate::common::write_project(
            root.join("fastgate.toml"),
            "[target.t]\nrunner = 'command'\ncommand = ['true']\n",
        )
        .unwrap();
    } else {
        hold_target(&sample);
    }
    let (pipe, bytes) = full_fifo(&root.join("blocked-stdout"));
    let mut child = enclosing_lease(&sample, mode);
    let workload = if settled {
        wait_until(&mut child, || settled_run(&sample));
        None
    } else {
        let marker = root.join("workload-ready");
        wait_until(&mut child, || read_pid(&marker).is_some());
        Some(pin(&marker))
    };
    let inner = pin(&root.join("inner.pid"));
    pidfd_send_signal(&inner, Signal::INT).expect("interrupt the foreground");
    let ended = exited(&inner, 12);
    let retired = workload.is_none_or(|workload| exited(&workload, 0));
    if !ended {
        let _ = pidfd_send_signal(&inner, Signal::KILL);
    }
    let out = child
        .wait_with_output()
        .expect("retire the enclosing lease");
    assert!(ended, "{mode} blocked the interrupted exit");
    assert!(retired, "the workload outlived its interrupted foreground");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|error| {
        panic!("{error}: {}\n{}", stdout(&out), crate::common::stderr(&out))
    });
    assert_eq!(doc["exec"]["exit_code"], 130, "{doc}");
    assert_eq!(doc["exec"]["left"], 0, "{doc}");
    assert_unchanged_fifo(pipe, bytes);
}

fn enclosing_lease(sample: &Sample, mode: &str) -> Child {
    sample.command().args([
        "queue", "exec", "--json", "--edit", "--threads", "1", "--memory", "256MiB", "--",
        "sh", "-ec", r#"printf '%s\n' "$$" > inner.pid; FASTGATE_GUARD=off exec "$1" run t "$2" > blocked-stdout"#,
        "fixture", env!("CARGO_BIN_EXE_fastgate"), mode,
    ]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("enclosing lease")
}

fn wait_until(child: &mut Child, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the enclosing lease ended early"
        );
        assert!(
            Instant::now() < deadline,
            "the foreground did not reach the expected state"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn settled_run(sample: &Sample) -> bool {
    let runs = sample.home.path().join("fastgate/logs");
    fs::read_dir(runs)
        .into_iter()
        .flatten()
        .flatten()
        .any(|project| {
            fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
                .any(|run| run.path().join("why.json").is_file())
        })
}

fn read_pid(path: &Path) -> Option<Pid> {
    Pid::from_raw(fs::read_to_string(path).ok()?.trim().parse().ok()?)
}

fn pin(path: &Path) -> OwnedFd {
    pidfd_open(read_pid(path).expect("pid marker"), PidfdFlags::empty()).expect("live fixture")
}

fn exited(pid: &OwnedFd, seconds: i64) -> bool {
    let mut fds = [PollFd::new(pid, PollFlags::IN)];
    poll(
        &mut fds,
        Some(&Timespec {
            tv_sec: seconds,
            tv_nsec: 0,
        }),
    )
    .unwrap()
        > 0
}

fn full_fifo(path: &Path) -> (File, usize) {
    mkfifoat(CWD, path, Mode::RUSR | Mode::WUSR).unwrap();
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .expect("hold both ends of the FIFO");
    let mut filled = 0;
    loop {
        match pipe.write(&[b'x'; 4096]) {
            Ok(bytes) => filled += bytes,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return (pipe, filled),
            Err(error) => panic!("fill the pipe: {error}"),
        }
    }
}

fn assert_unchanged_fifo(mut pipe: File, bytes: usize) {
    let mut buffer = vec![0; bytes];
    pipe.read_exact(&mut buffer).unwrap();
    assert!(buffer.iter().all(|byte| *byte == b'x'));
    assert_eq!(
        pipe.read(&mut [0]).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}
