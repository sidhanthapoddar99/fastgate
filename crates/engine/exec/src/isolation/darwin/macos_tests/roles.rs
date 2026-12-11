//! The workloads the darwin checks start: this test binary again, running only the `role` test
//! with the role named in its environment, so every workload is plain Rust with nothing to install.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The variable that names the role a started copy of this binary plays.
const ROLE_ENV: &str = "FG_DARWIN_ROLE";
/// The variable that gives a role its one argument.
const ARG_ENV: &str = "FG_DARWIN_ARG";

/// A command that runs `role` with `arg` in a copy of this binary.
pub(super) fn command(role: &str, arg: &str) -> Command {
    let me = std::env::current_exe().expect("this test binary");
    let mut command = Command::new(me);
    command
        .args([
            "isolation::darwin::macos_tests::roles::role",
            "--exact",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env(ROLE_ENV, role)
        .env(ARG_ENV, arg)
        .stdin(Stdio::null());
    command
}

fn arg() -> String {
    std::env::var(ARG_ENV).unwrap_or_default()
}

/// Writes `text` to the file `path` whole, so a reader never sees half of it.
fn publish(path: &str, text: &str) {
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, text).expect("written");
    std::fs::rename(&tmp, path).expect("published");
}

/// Plays the role this copy was started for, and does nothing in an ordinary test run.
#[test]
fn role() {
    let Ok(role) = std::env::var(ROLE_ENV) else {
        return;
    };
    match role.as_str() {
        "sleep" => std::thread::sleep(Duration::from_secs(120)),
        "setsid-sleep" => {
            rustix::process::setsid().expect("a session of its own");
            publish(&arg(), &std::process::id().to_string());
            std::thread::sleep(Duration::from_secs(120));
        }
        "escape" => {
            // The check that started this role ends the child, or it outlives this role on purpose.
            #[expect(clippy::zombie_processes, reason = "the check ends it")]
            let _child = command("setsid-sleep", &arg())
                .stdout(Stdio::null())
                .spawn()
                .expect("an escapee");
            std::thread::sleep(Duration::from_secs(120));
        }
        "fork-and-exit" => {
            let _child = command("setsid-sleep", &arg())
                .stdout(Stdio::null())
                .spawn()
                .expect("an orphan");
            std::process::exit(0);
        }
        "double-fork" => {
            let mut middle = command("fork-and-exit", &arg())
                .stdout(Stdio::null())
                .spawn()
                .expect("a middle process");
            let _ = middle.wait();
            std::thread::sleep(Duration::from_secs(120));
        }
        "spawn-later" => {
            // A short sleeper, so it ends by itself when the check kills this role first.
            std::thread::sleep(Duration::from_millis(300));
            let _ = Command::new("/bin/sleep")
                .arg("1")
                .stdin(Stdio::null())
                .status();
        }
        "alloc-fast" => alloc_fast(),
        "forker" => forker(),
        "jobcontrol" => jobcontrol(),
        "tty-after-setsid" => tty_after_setsid(),
        "launcher" => super::launcher(&arg()),
        "lifecycle" => super::lifecycle(),
        other => panic!("no role {other}"),
    }
}

/// Fills 64 MiB chunks with ones, touching every page, as fast as it can, up to 8 GiB.
fn alloc_fast() {
    let mut held = Vec::new();
    for _ in 0..128 {
        held.push(vec![1u8; 64 << 20]);
    }
    std::thread::sleep(Duration::from_secs(60));
    drop(held);
}

/// Starts a short-lived child every 10 ms for the seconds its argument names.
fn forker() {
    let secs: u64 = arg().parse().unwrap_or(3);
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        let _ = Command::new("/usr/bin/true").status();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Handles the terminate, terminal-stop and continue signals itself, as a test harness that
/// manages job control does, and so ignores a polite stop.
fn jobcontrol() {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGTSTP,
        signal_hook::consts::SIGCONT,
    ] {
        signal_hook::flag::register(signal, flag.clone()).expect("handled");
    }
    println!("handling");
    let _ = std::io::stdout().flush();
    std::thread::sleep(Duration::from_secs(120));
}

/// Starts a session of its own, as the top-level launcher does, and reports whether it can still
/// open the terminal, then writes to the output it inherited.
fn tty_after_setsid() {
    rustix::process::setsid().expect("a session of its own");
    match std::fs::OpenOptions::new().read(true).open("/dev/tty") {
        Ok(_) => println!("tty-open: ok"),
        Err(e) => println!("tty-open: error {}", e.raw_os_error().unwrap_or(0)),
    }
    println!("child-wrote");
    let _ = std::io::stdout().flush();
}

/// Where a role's copy writes the file its check reads.
pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fg-darwin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch");
    dir.join(name)
}
