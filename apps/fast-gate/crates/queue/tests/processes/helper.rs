//! The other side of each test: this test binary, started again as a child with `FGQ_MODE` set,
//! plays one run of another worktree. It signals each step by writing a file in the test's folder.

use fast_gate_queue::machine::Machine;
use fast_gate_queue::model::Amount;
use fast_gate_queue::{
    Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

pub const GIB: u64 = 1 << 30;

/// 8 threads and 64 GiB, all free; no reserve, so the budget is 8 threads with an edit lane of 2.
pub fn queue(root: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Amount::Count(0),
        memory_floor: Amount::Count(GIB),
        edit_lane: 25,
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&root.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    q
}

pub fn request(run: &str, project: &str, class: Class, threads: u32) -> Request {
    Request {
        run: RunId::new(run).expect("id"),
        project: project.into(),
        worktree: PathBuf::from("/w"),
        target: "t".into(),
        class,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: threads,
            threads_max: threads,
            memory: GIB,
            slots: Default::default(),
            locks: Default::default(),
        },
        cap: Cap::default(),
    }
}

/// What the child does.
#[derive(Debug, Clone, Copy)]
pub enum Mode {
    /// Take a lease, then sleep until killed.
    Hold,
    /// Take a lease, start `sleep` that inherits it, and exit.
    HoldChild,
    /// Wait for a lease, then exit at once.
    Wait,
    /// Ask once with `--no-wait`.
    NoWait,
    /// Take the admission lock, then sleep until killed.
    Admission,
}

/// A helper child, killed when the test lets go of it, so a failed test leaves no process behind.
pub struct Kid(pub Child);

impl Drop for Kid {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Kid {
    pub fn code(&mut self) -> Option<i32> {
        self.0.wait().expect("the helper exits").code()
    }
}

/// Starts this test binary as a child in `mode`, for run `run` of `project` asking `threads`.
pub fn spawn(root: &Path, mode: Mode, run: &str, project: &str, class: Class, threads: u32) -> Kid {
    spawn_env(root, mode, run, project, class, threads, &[])
}

pub fn spawn_env(
    root: &Path,
    mode: Mode,
    run: &str,
    project: &str,
    class: Class,
    threads: u32,
    env: &[(&str, &str)],
) -> Kid {
    let class = match class {
        Class::Edit => "edit",
        Class::Suite => "suite",
    };
    Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", "helper", "--nocapture", "--test-threads=1"])
        .env("FGQ_MODE", format!("{mode:?}"))
        .env("FGQ_ROOT", root)
        .env("FGQ_RUN", run)
        .env("FGQ_PROJECT", project)
        .env("FGQ_CLASS", class)
        .env("FGQ_THREADS", threads.to_string())
        .envs(env.iter().copied())
        .spawn()
        .map(Kid)
        .expect("the helper starts")
}

/// Waits until `root/<name>` exists, and returns what it holds.
pub fn await_file(root: &Path, name: &str) -> String {
    let path = root.join(name);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if let Ok(text) = std::fs::read_to_string(&path) {
            return text;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{} never appeared", path.display());
}

/// Whether `root/<name>` appears within `wait`.
pub fn appears(root: &Path, name: &str, wait: Duration) -> bool {
    let end = Instant::now() + wait;
    loop {
        if root.join(name).exists() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn kill9(kid: &mut Kid) {
    kid.0.kill().expect("SIGKILL");
    kid.0.wait().expect("reaped");
}

/// The child's side. Runs only when `FGQ_MODE` is set.
pub fn run_helper() {
    let Ok(mode) = std::env::var("FGQ_MODE") else {
        return;
    };
    let var = |k: &str| std::env::var(k).expect(k);
    let root = PathBuf::from(var("FGQ_ROOT"));
    let run = var("FGQ_RUN");
    let class = if var("FGQ_CLASS") == "edit" {
        Class::Edit
    } else {
        Class::Suite
    };
    let threads: u32 = var("FGQ_THREADS").parse().expect("threads");
    let q = queue(&root);
    let req = request(&run, &var("FGQ_PROJECT"), class, threads);
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).expect("signal");
    match mode.as_str() {
        "Admission" => {
            let _lock = q.store.admission().expect("admission");
            write(&format!("ready-{run}"), "");
            std::thread::sleep(Duration::from_secs(600));
        }
        "NoWait" => {
            let code = match q.admit(req, Wait::No, &mut |_| {}) {
                Ok(lease) => i32::from(lease.is_inherited()) + 10,
                Err(d) => i32::from(d.exit_code()),
            };
            std::process::exit(code);
        }
        _ => hold(&q, req, &mode, &root, &run, write),
    }
}

fn hold(q: &Queue, req: Request, mode: &str, root: &Path, run: &str, write: impl Fn(&str, &str)) {
    let lease = match q.admit(req, Wait::yes(), &mut |_| {}) {
        Ok(lease) => lease,
        Err(d) => std::process::exit(i32::from(d.exit_code())),
    };
    write(&format!("started-{run}"), &lease.threads().to_string());
    match mode {
        "Hold" => std::thread::sleep(Duration::from_secs(600)),
        // The child must outlive this helper, so it is never waited on.
        #[expect(
            clippy::zombie_processes,
            reason = "the child outlives the helper on purpose"
        )]
        "HoldChild" => {
            let child = Command::new("sleep").arg("600").spawn().expect("sleep");
            write(&format!("child-{run}"), &child.id().to_string());
        }
        _ => {}
    }
    let _ = root;
}
