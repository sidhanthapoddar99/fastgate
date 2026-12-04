use super::{RUFF, fixture, set_mode};
use crate::common::{Sample, code, stderr, stdout};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const FOREGROUND_LAUNCH: &str = r#"
import fcntl, os, sys, termios
os.setsid()
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
attrs = termios.tcgetattr(0)
attrs[3] |= termios.ISIG
attrs[6][termios.VINTR] = b'\x03'
termios.tcsetattr(0, termios.TCSANOW, attrs)
assert os.tcgetpgrp(0) == os.getpgrp()
os.closerange(3, os.sysconf('SC_OPEN_MAX'))
os.execv(sys.argv[1], sys.argv[1:])
"#;

const CHECKER_WAIT: &str = r#"
printf '%s\n' "$$" > "$FG_TTY_READY"
if ( : </dev/tty ) 2>/dev/null; then tty=present; else tty=absent; fi
if [ -t 0 ]; then input=terminal
elif IFS= read -r line; then input=data
else input=eof
fi
printf '%s %s\n' "$tty" "$input" >> "$FG_TTY_READY"
exec sleep 60
"#;

#[test]
fn ctrl_c_in_a_terminal_stops_the_gate_and_its_detached_recorded_unit() {
    let sample = fixture();
    let root = sample.dir.path();
    let ready = sample.home.path().join("tty-checker-ready");
    let tool = RUFF.replace("out='[]'", CHECKER_WAIT);
    fs::write(root.join("app/ruff"), tool).unwrap();
    fs::write(root.join("app/b.py"), "changed\n").unwrap();
    set_mode(&sample, "shadow");

    let mut foreground = Foreground::start(&sample, &ready);
    let observed = foreground.await_checker(&ready);
    let words: Vec<_> = observed.split_whitespace().collect();
    let [pid, tty, stdin] = words.as_slice() else {
        panic!("bad checker report: {observed:?}");
    };
    let pid = pid.parse().expect("checker PID");
    let traced = traced(pid);
    let tty_number = tty_number(pid);
    let stdin_device = fs::read_link(format!("/proc/{pid}/fd/0"));
    let output = foreground.interrupt();

    assert_eq!(
        code(&output),
        130,
        "{}\n{}",
        stdout(&output),
        stderr(&output)
    );
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).expect("the gate report");
    assert_eq!(doc["command"], "gate", "{doc}");
    assert!(traced, "the live checker must be under the recorder");
    assert_eq!(*tty, "absent", "the checker could open /dev/tty");
    assert_eq!(
        tty_number,
        Some(0),
        "the checker had a controlling terminal"
    );
    assert_eq!(*stdin, "eof", "the recorded checker did not see EOF");
    assert_eq!(
        stdin_device.expect("inspect the checker's stdin"),
        Path::new("/dev/null")
    );
}

struct Foreground {
    child: Option<Child>,
    exited: OwnedFd,
    checker: Option<OwnedFd>,
    terminal: File,
}

impl Foreground {
    fn start(sample: &Sample, ready: &Path) -> Self {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("PTY master");
        grantpt(&master).expect("grant terminal");
        unlockpt(&master).expect("unlock terminal");
        let name = ptsname(&master, Vec::new()).expect("PTY slave name");
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY;
        let slave = rustix::fs::open(name.as_c_str(), flags, Mode::empty()).expect("PTY slave");
        let fixture = sample.command();
        let child = Command::new("/usr/bin/python3")
            .env_clear()
            .envs(
                fixture
                    .get_envs()
                    .filter_map(|(key, value)| Some((key, value?))),
            )
            .env("PATH", "/usr/bin:/bin")
            .env("FG_TTY_READY", ready)
            .current_dir(sample.dir.path())
            .args(["-I", "-S", "-c", FOREGROUND_LAUNCH])
            .arg(fixture.get_program())
            .args([
                "gate",
                "--all",
                "--json",
                "--no-cache",
                "--config-dir",
                ".fastgate-settings",
            ])
            .stdin(File::from(slave))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start fastgate as the foreground job");
        let exited = pin(Pid::from_child(&child));
        Self {
            child: Some(child),
            exited,
            checker: None,
            terminal: File::from(master),
        }
    }

    fn await_checker(&mut self, ready: &Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(observed) = fs::read_to_string(ready)
                && let Some((pid, report)) = observed.split_once('\n')
            {
                self.checker.get_or_insert_with(|| {
                    let raw = pid.parse().expect("checker PID");
                    pin(Pid::from_raw(raw).expect("positive checker PID"))
                });
                if report.ends_with('\n') {
                    return observed;
                }
            }
            if exited(&self.exited, Duration::from_millis(20)) {
                let output = self.finish();
                panic!(
                    "checker never started: {}\n{}",
                    stdout(&output),
                    stderr(&output)
                );
            }
            assert!(
                Instant::now() < deadline,
                "checker never reported its terminal state"
            );
        }
    }

    fn interrupt(mut self) -> Output {
        self.terminal
            .write_all(b"\x03")
            .expect("press Ctrl-C on the PTY");
        if !exited(&self.exited, Duration::from_secs(10)) {
            panic!("fastgate did not handle the terminal's Ctrl-C");
        }
        if !exited(self.checker.as_ref().unwrap(), Duration::from_secs(3)) {
            panic!("fastgate exited without stopping the recorded checker");
        }
        self.finish()
    }

    fn finish(&mut self) -> Output {
        self.child
            .take()
            .unwrap()
            .wait_with_output()
            .expect("read fastgate's report")
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        if let Some(checker) = self.checker.as_ref() {
            let _ = pidfd_send_signal(checker, Signal::KILL);
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn pin(pid: Pid) -> OwnedFd {
    pidfd_open(pid, PidfdFlags::empty()).expect("pin the fixture process")
}

fn exited(pid: &OwnedFd, limit: Duration) -> bool {
    let delay = Timespec {
        tv_sec: limit.as_secs().try_into().unwrap(),
        tv_nsec: limit.subsec_nanos().into(),
    };
    poll(&mut [PollFd::new(pid, PollFlags::IN)], Some(&delay)).expect("wait on the pidfd") > 0
}

fn traced(pid: i32) -> bool {
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    status
        .lines()
        .find_map(|line| line.strip_prefix("TracerPid:"))
        .and_then(|value| value.trim().parse::<u32>().ok())
        .and_then(|tracer| fs::read_to_string(format!("/proc/{tracer}/comm")).ok())
        .is_some_and(|command| command.trim() == "strace")
}

fn tty_number(pid: i32) -> Option<i32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // tty_nr is field seven, four fields after the parenthesized comm.
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(4)?
        .parse()
        .ok()
}
