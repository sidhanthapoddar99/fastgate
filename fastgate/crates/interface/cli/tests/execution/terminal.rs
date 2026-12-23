//! The live view on a real terminal: however it ends, the terminal is given back, and it does
//! not go on without one.

mod last_page;
mod projects;
mod turned_on;

use crate::common::Sample;
use crate::common::terminal::pair;
use rustix::fd::{AsFd, OwnedFd};
use rustix::process::{Pid, Signal, kill_process};
use rustix::termios::{LocalModes, Termios, tcgetattr};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const ENTERS: &str = "\x1b[?1049h";
const LEAVES: &str = "\x1b[?1049l";
const SHOWS_CURSOR: &str = "\x1b[?25h";

/// Run just this test as the shell in a new session. Changing the shared
/// harness's session would affect other tests. Making the view itself the
/// session leader would orphan its group, so the kernel would ignore Ctrl+Z.
fn in_session(check: impl FnOnce()) {
    const CHILD: &str = "FG_TEST_TERMINAL_SESSION";
    let thread = std::thread::current();
    let name = thread.name().expect("a named test");
    if std::env::var(CHILD).as_deref() == Ok(name) {
        rustix::process::setsid().expect("a private session");
        check();
        return;
    }

    // A shell can leave these signals ignored or blocked across exec.
    // Reset both in the child, before the harness starts its threads.
    const RESET: &str = r"
import os, signal, sys
signals = (signal.SIGHUP, signal.SIGTERM, signal.SIGTSTP, signal.SIGCONT)
for sig in signals:
    signal.signal(sig, signal.SIG_DFL)
signal.pthread_sigmask(signal.SIG_UNBLOCK, signals)
os.execv(sys.argv[1], sys.argv[1:])
";
    let run = Command::new("/usr/bin/python3")
        .args(["-I", "-S", "-c", RESET])
        .arg(std::env::current_exe().expect("the test binary"))
        .args(["--exact", name])
        .env(CHILD, name)
        .output()
        .expect("start the terminal test");
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success() && out.contains("1 passed;"),
        "isolated test {name} ({}):\n{out}\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
}

/// The Global page's label and its key have different styles, and an optional
/// warning count between them. Running appears once the first status arrives.
fn first_page(text: &str) -> bool {
    static STYLE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap());
    static GLOBAL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"Global +(?:![1-9]\+? +)?9 │").unwrap());
    text.contains("Running") && GLOBAL.is_match(&STYLE.replace_all(text, ""))
}

/// How long to wait for a view that must end.
const ENDS: Duration = Duration::from_secs(30);

struct View {
    child: Child,
    /// The end that a terminal program holds. `None` once it is closed.
    master: Option<OwnedFd>,
    /// The end that the view has, kept open to read its modes.
    slave: OwnedFd,
    before: Termios,
    output: Arc<Mutex<Vec<u8>>>,
    /// Keeps the output until it is told that the terminal closes.
    reader: Option<std::thread::JoinHandle<()>>,
    closes: Arc<AtomicBool>,
    _sample: Arc<Sample>,
}

impl Drop for View {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
        self.closes.store(true, Ordering::Relaxed);
    }
}

/// Adds what the view writes to `output`.
fn reader(
    master: OwnedFd,
    output: Arc<Mutex<Vec<u8>>>,
    closes: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut from = std::fs::File::from(master);
        let mut bytes = [0; 4096];
        while !closes.load(Ordering::Relaxed) {
            match from.read(&mut bytes) {
                Ok(n) => output
                    .lock()
                    .expect("no panic")
                    .extend_from_slice(&bytes[..n]),
                // Nothing yet, or the view has ended.
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    })
}

impl View {
    /// Opens it at 120 by 40 and waits for the first page with numbers.
    fn open() -> Self {
        let view = Self::start(Arc::new(Sample::without_home()), &["tui"]);
        view.wait_for("the first page", |v| first_page(&v.text()));
        assert!(view.is_raw(), "keys reach the view one by one");
        view
    }

    /// Starts it with these arguments and does not wait for anything it shows.
    fn start(sample: Arc<Sample>, args: &[&str]) -> Self {
        let mut command = sample.command();
        // As a shell starts a command typed at its prompt.
        command.args(args).process_group(0);
        Self::of(sample, command)
    }

    /// Starts `command`, which becomes the view, at a terminal.
    fn of(sample: Arc<Sample>, mut command: Command) -> Self {
        let (master, slave) = pair(Some((40, 120)));
        let before = tcgetattr(&slave).expect("its modes");
        let own = |fd: &OwnedFd| fd.as_fd().try_clone_to_owned().expect("one more handle");
        let child = command
            .env("TERM", "xterm-256color")
            .stdin(own(&slave))
            .stdout(own(&slave))
            .stderr(own(&slave))
            .spawn()
            .expect("the view starts");
        let output = Arc::new(Mutex::new(Vec::new()));
        rustix::io::ioctl_fionbio(&master, true).expect("reads that do not wait");
        let closes = Arc::new(AtomicBool::new(false));
        let reader = reader(own(&master), Arc::clone(&output), Arc::clone(&closes));
        Self {
            child,
            master: Some(master),
            slave,
            before,
            output,
            reader: Some(reader),
            closes,
            _sample: sample,
        }
    }

    /// As when the window of a terminal program closes.
    fn close(&mut self) {
        self.closes.store(true, Ordering::Relaxed);
        let reader = self.reader.take().expect("closed once");
        reader.join().expect("the reader ends");
        self.master = None;
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output.lock().expect("no panic")).into_owned()
    }

    fn is_raw(&self) -> bool {
        let modes = tcgetattr(&self.slave).expect("its modes").local_modes;
        !modes.contains(LocalModes::ICANON)
    }

    fn wait_for(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !holds(self) {
            assert!(Instant::now() < end, "no {what}:\n{:?}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn press(&self, keys: &str) {
        let master = self.master.as_ref().expect("an open terminal");
        rustix::io::write(master, keys.as_bytes()).expect("the keys arrive");
    }

    fn signal(&self, signal: Signal) {
        kill_process(Pid::from_child(&self.child), signal).expect("the signal arrives");
    }

    fn ends_within(&mut self, most: Duration) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("its state") {
                return status;
            }
            assert!(start.elapsed() < most, "it still runs:\n{:?}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The modes as before, the first screen, and the cursor.
    fn is_given_back(&self) {
        self.wait_for("end of the second screen", |v| v.text().contains(LEAVES));
        let text = self.text();
        let end = &text[text.rfind(LEAVES).expect("it leaves")..];
        assert!(
            end.contains(SHOWS_CURSOR) || text.ends_with(SHOWS_CURSOR),
            "{end:?}"
        );
        let now = tcgetattr(&self.slave).expect("its modes");
        assert_eq!(now.local_modes, self.before.local_modes);
        assert_eq!(now.input_modes, self.before.input_modes);
    }
}

#[test]
fn q_gives_the_terminal_back() {
    in_session(|| {
        let mut view = View::open();
        view.press("q");
        assert!(view.ends_within(ENDS).success());
        view.is_given_back();
    });
}

#[test]
fn a_request_to_stop_gives_the_terminal_back() {
    in_session(|| {
        for signal in [Signal::TERM, Signal::HUP] {
            let mut view = View::open();
            view.signal(signal);
            assert!(view.ends_within(ENDS).success());
            view.is_given_back();
        }
    });
}

/// The state letter that the kernel gives the process: `T` while it is stopped.
fn state(view: &View) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", view.child.id())).ok()?;
    stat.rsplit_once(") ")?.1.chars().next()
}

#[test]
fn ctrl_z_gives_the_terminal_to_the_shell_until_it_goes_on() {
    in_session(|| {
        let mut view = View::open();
        for round in 1..=2 {
            view.press("\x1a");
            view.wait_for("stop", |v| state(v) == Some('T'));
            view.is_given_back();
            let entered = view.text().matches(ENTERS).count();
            assert_eq!(entered, round, "it took the terminal before it was stopped");
            view.signal(Signal::CONT);
            view.wait_for("second start", |v| {
                let text = v.text();
                let again = text.rfind(ENTERS).unwrap_or(0);
                v.is_raw() && text.matches(ENTERS).count() > entered && first_page(&text[again..])
            });
        }
        view.press("2q");
        assert!(view.ends_within(ENDS).success());
        view.is_given_back();
    });
}

/// Nobody reads what it writes, so it stays inside a write and cannot end by itself.
#[test]
fn a_terminal_that_takes_no_output_gets_its_modes_back_too() {
    in_session(|| {
        let mut view = View::open();
        let reader = view.reader.take().expect("it reads");
        view.closes.store(true, Ordering::Relaxed);
        reader.join().expect("the reader ends");
        // Each change of the page writes a frame, and far fewer than these fill the terminal.
        for page in ["2", "3", "4", "5"].iter().cycle().take(60) {
            view.press(page);
            std::thread::sleep(Duration::from_millis(50));
        }
        view.signal(Signal::TERM);
        assert_eq!(view.ends_within(ENDS).code(), Some(3));
        let now = tcgetattr(&view.slave).expect("its modes");
        assert_eq!(now.local_modes, view.before.local_modes);
        assert_eq!(now.input_modes, view.before.input_modes);
    });
}

/// Nothing tells it that its terminal is gone, because it has no controlling terminal here. It
/// has to find out by itself.
#[test]
fn a_closed_terminal_ends_it() {
    in_session(|| {
        let mut view = View::open();
        view.close();
        let status = view.ends_within(ENDS);
        assert!(!status.success(), "the view could not go on");
    });
}
