//! A stand-in for the user's systemd bus, for tests. A program started with
//! `XDG_RUNTIME_DIR` set to [`FakeSystemd::runtime`] reaches it through the standard addresses, and
//! a test build of fastgate only through [`MANAGER_ENV`], because it ignores that variable:
//! a bus client, such as fastgate itself or `busctl`, through the folder's `bus`, where the fake
//! serves the bus itself, and `systemctl` and `systemd-run` through `systemd/private`, which leads
//! to the real user manager. The fake
//! forwards every call to the real user manager, except the calls a test's [`Rule`] answers,
//! holds or loses, so the test speaks the real protocol and changes only what it names.
#![cfg(target_os = "linux")]

mod rule;
mod serve;

pub use rule::{Answer, Call, Gate, Properties, Rule, Value};
use std::io;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Names the runtime folder of the manager a test build of fastgate uses.
pub const MANAGER_ENV: &str = "FG_TEST_MANAGER";

/// A fake bus in a runtime folder. Dropping it removes what it put there, so later clients find
/// no bus.
pub struct FakeSystemd {
    dir: Folder,
    env: [(&'static str, String); 3],
    shared: Arc<serve::Shared>,
    // Without a real manager, a socket nobody serves still makes the folder look like a
    // manager's, so a client that only needs the bus finds this one.
    _no_manager: Option<UnixListener>,
}

impl FakeSystemd {
    /// A fake bus in a runtime folder of its own.
    pub fn start(rules: Vec<Rule>) -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("fg-bus-")
            .tempdir_in(short_base())?;
        Self::serve(Folder::Own(dir), rules)
    }

    /// A fake bus in `dir`, a runtime folder the test already gives its clients, such as the one
    /// that holds their queue.
    pub fn start_in(dir: &Path, rules: Vec<Rule>) -> io::Result<Self> {
        Self::serve(Folder::Given(dir.to_owned()), rules)
    }

    fn serve(dir: Folder, rules: Vec<Rule>) -> io::Result<Self> {
        let systemd = dir.path().join("systemd");
        std::fs::create_dir(&systemd)?;
        let real = real_runtime();
        let manager = real.join("systemd/private");
        let no_manager = if manager.exists() {
            std::os::unix::fs::symlink(&manager, systemd.join("private"))?;
            None
        } else {
            Some(UnixListener::bind(systemd.join("private"))?)
        };
        let listener = UnixListener::bind(dir.path().join("bus"))?;
        let shared = Arc::new(serve::Shared::new(rules, real.join("bus")));
        let accepting = Arc::clone(&shared);
        std::thread::spawn(move || serve::accept(&listener, &accepting));
        let runtime = dir.path().display().to_string();
        let env = [
            (
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={runtime}/bus"),
            ),
            ("XDG_RUNTIME_DIR", runtime.clone()),
            (MANAGER_ENV, runtime),
        ];
        Ok(Self {
            dir,
            env,
            shared,
            _no_manager: no_manager,
        })
    }

    /// The folder to give a client as `XDG_RUNTIME_DIR`.
    pub fn runtime(&self) -> &Path {
        self.dir.path()
    }

    /// What points a client at the fake: its runtime folder, and its bus for a client that
    /// would otherwise take the bus address it inherited.
    pub fn env(&self) -> [(&str, &str); 3] {
        self.env
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()))
    }

    pub fn point<'c>(&self, cmd: &'c mut Command) -> &'c mut Command {
        cmd.envs(self.env())
    }

    /// Every call that reached the fake, in order, without the bus's own methods.
    pub fn calls(&self) -> Vec<Call> {
        self.shared.calls()
    }

    /// How many connections clients have made.
    pub fn connections(&self) -> u32 {
        self.shared.greeted()
    }

    /// The calls of one method.
    pub fn calls_to(&self, member: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.member == member)
            .collect()
    }
}

enum Folder {
    Own(tempfile::TempDir),
    Given(PathBuf),
}

impl Folder {
    fn path(&self) -> &Path {
        match self {
            Self::Own(dir) => dir.path(),
            Self::Given(dir) => dir,
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Self::Given(dir) = self {
            let _ = std::fs::remove_file(dir.join("bus"));
            let _ = std::fs::remove_dir_all(dir.join("systemd"));
        }
    }
}

impl Drop for FakeSystemd {
    fn drop(&mut self) {
        self.shared.stop();
        // A connection wakes the accept loop, which then sees it was stopped.
        let _ = std::os::unix::net::UnixStream::connect(self.dir.path().join("bus"));
    }
}

/// Stops the unit that `call` names through the real manager and waits until the manager knows it no
/// longer. As a hook before a forwarded Stop, it makes that Stop come too late, as one does when
/// the unit ended in between.
pub fn end_unit(call: &Call) {
    let ask = |method: &str, args: &[&str]| {
        Command::new("busctl")
            .env("XDG_RUNTIME_DIR", real_runtime())
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .args(["--user", method, "org.freedesktop.systemd1", &call.path])
            .arg("org.freedesktop.systemd1.Unit")
            .args(args)
            .output()
            .expect("busctl runs")
            .status
            .success()
    };
    assert!(ask("call", &["Stop", "s", "fail"]), "stop {}", call.path);
    let end = Instant::now() + Duration::from_secs(20);
    while ask("get-property", &["Id"]) {
        assert!(Instant::now() < end, "{} did not end", call.path);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The real user's runtime folder, where the real manager and bus are.
fn real_runtime() -> PathBuf {
    PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()))
}

/// A socket path must fit in 108 bytes, so the folder goes where the path stays short.
fn short_base() -> PathBuf {
    let temp = std::env::temp_dir();
    if temp.as_os_str().len() <= 48 {
        temp
    } else {
        PathBuf::from("/tmp")
    }
}
