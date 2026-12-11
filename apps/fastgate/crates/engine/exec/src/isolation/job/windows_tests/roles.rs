//! The workloads the Job checks start: this test binary again, running only the `role` test with
//! the role named in its environment, so every workload is plain Rust with nothing to install.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// The variable that names the role a started copy of this binary plays.
pub(super) const ROLE_ENV: &str = "FG_JOB_ROLE";
/// The variable that gives a role its one argument.
pub(super) const ARG_ENV: &str = "FG_JOB_ARG";

/// The program and arguments that run `role` in a copy of this binary.
pub(super) fn argv() -> (PathBuf, Vec<String>) {
    let me = std::env::current_exe().expect("this test binary");
    let args = [
        "isolation::job::windows_tests::roles::role",
        "--exact",
        "--nocapture",
        "--test-threads",
        "1",
    ];
    (me, args.into_iter().map(str::to_owned).collect())
}

/// The variables that make a copy play `role` with `arg`.
pub(super) fn env(role: &str, arg: &str) -> Vec<(String, String)> {
    vec![
        (ROLE_ENV.to_owned(), role.to_owned()),
        (ARG_ENV.to_owned(), arg.to_owned()),
    ]
}

fn arg() -> String {
    std::env::var(ARG_ENV).unwrap_or_default()
}

/// Plays the role this copy was started for, and does nothing in an ordinary test run.
#[test]
fn role() {
    let Ok(role) = std::env::var(ROLE_ENV) else {
        return;
    };
    match role.as_str() {
        "sleep" => std::thread::sleep(Duration::from_secs(120)),
        "print" => {
            print!("out-line");
            eprint!("err-line");
            let _ = std::io::stdout().flush();
            std::process::exit(7);
        }
        "spawn-sleeper" => spawn_sleeper(),
        "orphan" => orphan(),
        "show-var" => {
            let set = std::env::var_os(arg()).is_some();
            print!("{}", if set { "var-is-set" } else { "var-is-unset" });
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
        "alloc" => alloc(),
        "creep" => creep(),
        "gated" => gated(),
        "lock" => lock(),
        "exit" => std::process::exit(0),
        "holder" => holder(),
        other => panic!("no role {other}"),
    }
}

/// Starts a sleeping copy of itself and exits at once, leaving the copy running in its Job.
fn orphan() {
    let (program, args) = argv();
    // The sleeper is ended with this process's Job, which is what the check watches.
    #[expect(clippy::zombie_processes, reason = "its Job ends it")]
    let child = std::process::Command::new(program)
        .args(args)
        .envs(env("sleep", ""))
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("a sleeper");
    println!("sleeper {}", child.id());
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}

/// Starts a sleeping copy of itself, prints its ID, and sleeps.
fn spawn_sleeper() {
    let (program, args) = argv();
    // The sleeper is ended with this process's Job, which is what the check watches.
    #[expect(clippy::zombie_processes, reason = "its Job ends it")]
    let child = std::process::Command::new(program)
        .args(args)
        .envs(env("sleep", ""))
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("a sleeper");
    println!("sleeper {}", child.id());
    let _ = std::io::stdout().flush();
    std::thread::sleep(Duration::from_secs(120));
}

/// Commits the bytes its argument names, touching every page, and exits 0, or 3 when the commit
/// is refused.
fn alloc() {
    let bytes: usize = arg().parse().expect("a byte count");
    let mut held: Vec<u8> = Vec::new();
    if held.try_reserve_exact(bytes).is_err() {
        println!("refused");
        std::process::exit(3);
    }
    held.resize(bytes, 1);
    println!("committed {}", held.len());
    std::process::exit(0);
}

/// Commits one MiB at a time, touching every page, until a commit is refused, then exits 3.
fn creep() {
    let mut held: Vec<Vec<u8>> = Vec::new();
    loop {
        let mut chunk: Vec<u8> = Vec::new();
        if chunk.try_reserve_exact(1 << 20).is_err() {
            println!("refused after {} MiB", held.len());
            let _ = std::io::stdout().flush();
            std::process::exit(3);
        }
        chunk.resize(1 << 20, 1);
        held.push(chunk);
    }
}

/// Enters the run Job its starter named and waits for the start line, as a fastgate process does
/// first thing, then says so.
fn gated() {
    match super::super::start::enter() {
        Ok(()) => println!("entered"),
        Err(e) => {
            println!("refused {e}");
            std::process::exit(4);
        }
    }
    let _ = std::io::stdout().flush();
}

/// Holds an exclusive lock on the file its argument names until it is killed.
fn lock() {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(arg())
        .expect("the lock file");
    file.lock().expect("locked");
    println!("locked");
    let _ = std::io::stdout().flush();
    std::thread::sleep(Duration::from_secs(120));
}

/// Makes the run Job its argument names, holds its only handle, starts a sleeper in it, prints
/// the sleeper's ID and sleeps, so its starter can kill the holder and watch the Job end.
fn holder() {
    use super::super::os::{Asked, Job};
    let (job, _) = Job::create(Some(&arg()), Asked::default()).expect("the run Job");
    let (program, args) = argv();
    let env = env("sleep", "");
    let plan = super::super::start::Plan {
        program: &program,
        args: &args,
        env: &env,
        cwd: None,
        shares_output: false,
    };
    let mut sleeper = super::super::start::spawn(&job, &plan).expect("a sleeper");
    sleeper.resume().expect("resumed");
    println!("sleeper {}", sleeper.identity().pid);
    let _ = std::io::stdout().flush();
    std::thread::sleep(Duration::from_secs(120));
}
