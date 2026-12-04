use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) const WORKER: &str = "__land-worker";
pub(super) const POSTSUBMIT: &str = "__land-postsubmit-worker";
const DETACH: &str = "import subprocess, sys\nsubprocess.Popen(sys.argv[1:], close_fds=True, start_new_session=True)";
const ENV: &[&str] = &[
    "HOME",
    "PATH",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "MISE_DATA_DIR",
    "USER",
    "LOGNAME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "FASTGATE_PARITY_STUDIO",
    super::WINDOW,
];
const FIXTURE_ENV: &[&str] = &[
    "FASTGATE_PRIVATE_QUEUE",
    "FG_TEST_RUNTIME",
    "FG_TEST_VIEW_RUNTIME",
];

pub(super) fn start(home: &Path, worker: &str) -> io::Result<()> {
    let binary = std::env::current_exe()?;
    let status = Command::new("/usr/bin/python3")
        .env_clear()
        .envs(environment())
        .env(fastgate_home::HOME_ENV, home)
        .current_dir(home)
        .args(["-I", "-c", DETACH])
        .arg(binary)
        .arg(worker)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other("could not launch the landing worker"));
    }
    Ok(())
}

pub(super) fn environment() -> impl Iterator<Item = (&'static str, OsString)> {
    let fixture = std::env::var_os(fastgate_queue::PRIVATE_QUEUE_ENV).is_some();
    ENV.iter()
        .copied()
        .chain(FIXTURE_ENV.iter().copied().filter(move |_| fixture))
        .filter_map(|name| std::env::var_os(name).map(|value| (name, value)))
        .chain([
            ("LC_ALL", "C.UTF-8".into()),
            ("NO_COLOR", "1".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
        ])
}
