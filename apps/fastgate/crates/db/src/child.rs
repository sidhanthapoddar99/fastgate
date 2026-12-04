//! Run a child and stay its parent, so cleanup still runs when a runner stops the child.
//!
//! A [`Guard`] holds the termination signals from its install until the child is reaped:
//! - before the child starts, a signal is kept, and the child never starts;
//! - while the child runs, a signal another process sent is passed to the child once. A signal
//!   from the terminal is not passed on, because the terminal sent it to the whole foreground
//!   group, the child included.
//! - after the child is reaped, a signal acts as it would with no handler: it ends this process.
//!   So a slow cleanup can still be interrupted.

use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::SignalsInfo;
use signal_hook::iterator::exfiltrator::WithRawSiginfo;
use std::io;
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard};

const HELD: [i32; 4] = [SIGTERM, SIGINT, SIGHUP, SIGQUIT];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No child yet.
    Setup,
    /// The child runs, with this process ID.
    Child(i32),
    /// The child is reaped, or will never start.
    Done,
}

#[derive(Debug)]
struct State {
    phase: Phase,
    /// The first signal that came before the child started.
    before_child: Option<i32>,
    /// The signals already passed to the child.
    forwarded: Vec<i32>,
}

/// The termination signals, held for one child's life. See the module.
pub struct Guard {
    state: Arc<Mutex<State>>,
}

impl Guard {
    /// Hold the termination signals from now on.
    pub fn install() -> io::Result<Guard> {
        let state = Arc::new(Mutex::new(State {
            phase: Phase::Setup,
            before_child: None,
            forwarded: Vec::new(),
        }));
        let mut signals = SignalsInfo::<WithRawSiginfo>::new(HELD)?;
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for origin in signals.forever() {
                on_signal(&shared, &origin);
            }
        });
        Ok(Guard { state })
    }

    /// The signal that came before the child started, if one did.
    pub fn interrupted(&self) -> Option<i32> {
        lock(&self.state).before_child
    }

    /// Start `cmd`, unless a signal came first, and wait for it. `None` when it never started.
    pub fn run(&self, mut cmd: Command) -> io::Result<Option<ExitStatus>> {
        let mut child = {
            let mut st = lock(&self.state);
            if st.before_child.is_some() {
                st.phase = Phase::Done;
                return Ok(None);
            }
            let child = fastgate_exec::launch::spawn(&mut cmd);
            st.phase = match &child {
                Ok(c) => Phase::Child(c.id() as i32),
                Err(_) => Phase::Done,
            };
            child?
        };
        let status = child.wait();
        lock(&self.state).phase = Phase::Done;
        status.map(Some)
    }

    /// From now on a signal ends this process as it would with no handler. A signal that came
    /// before the child started ends it now.
    pub fn finish(self) {
        if let Some(sig) = self.interrupted() {
            drop(self);
            die_by(sig);
        }
    }
}

impl Drop for Guard {
    /// A guard dropped without [`Guard::finish`] stops holding: later signals act as the default.
    fn drop(&mut self) {
        lock(&self.state).phase = Phase::Done;
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|p| p.into_inner())
}

fn on_signal(state: &Mutex<State>, origin: &libc::siginfo_t) {
    let sig = origin.si_signo;
    let mut st = lock(state);
    match st.phase {
        Phase::Setup => {
            st.before_child.get_or_insert(sig);
        }
        Phase::Child(pid) => {
            let from_terminal = kernel_signal(origin);
            if !from_terminal && !st.forwarded.contains(&sig) {
                st.forwarded.push(sig);
                if let (Some(pid), Some(s)) = (
                    rustix::process::Pid::from_raw(pid),
                    rustix::process::Signal::from_named_raw(sig),
                ) {
                    let _ = rustix::process::kill_process(pid, s);
                }
            }
        }
        Phase::Done => {
            drop(st);
            die_by(sig);
        }
    }
}

#[cfg(target_os = "linux")]
fn kernel_signal(origin: &libc::siginfo_t) -> bool {
    origin.si_code == libc::SI_KERNEL
}

#[cfg(target_os = "macos")]
fn kernel_signal(_: &libc::siginfo_t) -> bool {
    // Darwin has no SI_KERNEL signal origin code.
    false
}

/// End this process by `sig`, with its default action, so a parent that reads the wait status sees
/// the signal. If that fails, exit with the shell's code for it.
pub fn die_by(sig: i32) -> ! {
    let _ = signal_hook::low_level::emulate_default_handler(sig);
    std::process::exit(128 + sig)
}

/// Start `cmd`, hold the termination signals until it is reaped, and return its status.
pub fn run_forwarding(cmd: Command) -> io::Result<ExitStatus> {
    let guard = Guard::install()?;
    let status = guard.run(cmd)?;
    let sig = guard.interrupted();
    guard.finish();
    status.ok_or_else(|| io::Error::other(format!("interrupted by signal {sig:?}")))
}

/// How a wrapper passes a child's end on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOn {
    /// The same exit code.
    Code(u8),
    /// Death by the same signal.
    Signal(i32),
}

pub fn pass_on(status: &ExitStatus) -> PassOn {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(c), _) => PassOn::Code(u8::try_from(c).unwrap_or(1)),
        (None, Some(s)) => PassOn::Signal(s),
        (None, None) => PassOn::Code(255),
    }
}

/// The status as a shell reports it: the exit code, or 128 plus the signal that ended the child.
pub fn shell_code(status: &ExitStatus) -> u8 {
    match pass_on(status) {
        PassOn::Code(c) => c,
        PassOn::Signal(s) => u8::try_from(128 + s).unwrap_or(255),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    /// The probes signal their own process, so each runs in a fresh copy of this test binary, where
    /// no other test's guard can see the signal.
    fn probe(name: &str) -> ExitStatus {
        let mut command = Command::new(std::env::current_exe().expect("exe"));
        command
            .args([
                &format!("child::tests::{name}"),
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("FG_SIGNAL_PROBE", "1")
            .stdout(std::process::Stdio::null());
        fastgate_exec::launch::status(&mut command).expect("the probe runs")
    }

    fn probing() -> bool {
        std::env::var_os("FG_SIGNAL_PROBE").is_some()
    }

    fn term_me_after(ms: u64) -> std::thread::JoinHandle<()> {
        let me = rustix::process::getpid();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            rustix::process::kill_process(me, rustix::process::Signal::TERM).expect("kill");
        })
    }

    #[test]
    fn a_sent_term_reaches_the_child_once() {
        assert_eq!(
            probe("forwards_once").code(),
            Some(1),
            "two terms to us, one to the child"
        );
    }

    #[test]
    #[ignore = "a probe: run in its own process"]
    fn forwards_once() {
        if !probing() {
            return;
        }
        let guard = Guard::install().expect("held");
        let mut c = Command::new("sh");
        // The child counts the terms it gets, over two one-second waits, and exits with the count.
        c.args([
            "-c",
            "n=0; trap 'n=$((n+1))' TERM; sleep 1 & wait; sleep 1 & wait; exit $n",
        ]);
        let (a, b) = (term_me_after(300), term_me_after(600));
        let status = guard.run(c).expect("runs").expect("started");
        a.join().expect("joined");
        b.join().expect("joined");
        std::process::exit(status.code().unwrap_or(99));
    }

    #[test]
    fn a_signal_before_the_child_keeps_it_from_starting() {
        assert_eq!(probe("holds_before_the_child").code(), Some(0));
    }

    #[test]
    #[ignore = "a probe: run in its own process"]
    fn holds_before_the_child() {
        if !probing() {
            return;
        }
        let guard = Guard::install().expect("held");
        term_me_after(0).join().expect("joined");
        let deadline = Instant::now() + Duration::from_secs(5);
        while guard.interrupted().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let held = guard.interrupted() == Some(SIGTERM);
        let never = guard
            .run(Command::new("false"))
            .expect("no error")
            .is_none();
        std::process::exit(if held && never { 0 } else { 1 });
    }

    #[test]
    fn after_the_child_a_signal_ends_this_process_by_itself() {
        assert_eq!(probe("default_after_the_child").signal(), Some(SIGTERM));
    }

    #[test]
    #[ignore = "a probe: run in its own process"]
    fn default_after_the_child() {
        if !probing() {
            return;
        }
        let guard = Guard::install().expect("held");
        guard.run(Command::new("true")).expect("runs");
        term_me_after(0).join().expect("joined");
        std::thread::sleep(Duration::from_secs(5));
        std::process::exit(0);
    }

    #[test]
    fn a_killed_child_is_passed_on_as_its_signal() {
        let status = ExitStatus::from_raw(SIGTERM);
        assert_eq!(pass_on(&status), PassOn::Signal(SIGTERM));
        assert_eq!(shell_code(&status), 143);
        assert_eq!(pass_on(&ExitStatus::from_raw(3 << 8)), PassOn::Code(3));
    }
}
