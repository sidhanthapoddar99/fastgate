//! `fast-gate queue`: a run that fills the edit lane makes the next wait; the list, `why`, hold,
//! release and cancel steer them; `exec` passes the lease's width down, measures the run, and a
//! run inside another run takes no second share but may claim connections.

mod cgroups;
mod claims;
#[path = "../common/mod.rs"]
mod common;
mod exec;
mod homes;
mod steer;

use common::{Sample, code, stderr};
use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The edit lane is all of the budget but the one thread suites keep, and nothing is reserved, so
/// edit runs ignore the machine's other load and only fast-gate's own leases decide who waits.
pub(crate) const GLOBAL: &str =
    "[reserve]\ncpu = \"0\"\nmemory = \"0%\"\nmemory-floor = \"1MiB\"\nedit-lane = \"99%\"\n";

pub(crate) fn sample() -> Sample {
    let s = Sample::new();
    let home = s.home.path().join("fastgate");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::write(home.join("config.toml"), GLOBAL).expect("global config");
    s
}

/// A `fast-gate` started in the background, killed on drop with its run's slice.
pub(crate) struct Bg(Child, std::path::PathBuf);

impl Drop for Bg {
    /// Kills its whole process group: the command under the lease too, which outlives a killed
    /// `fast-gate` on purpose.
    fn drop(&mut self) {
        let group = format!("-{}", self.0.id());
        let _ = Command::new("kill").args(["-KILL", "--", &group]).output();
        let _ = self.0.wait();
        stop_slices(&self.1);
    }
}

impl Bg {
    pub(crate) fn start(s: &Sample, args: &[&str]) -> Self {
        Self::start_env(s, args, &[])
    }

    pub(crate) fn start_env(s: &Sample, args: &[&str], env: &[(&str, &str)]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(args)
            .current_dir(s.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", s.home.path())
            .env("FASTGATE_HOME", s.home.path().join("fastgate"))
            .env("XDG_RUNTIME_DIR", s.runtime())
            .env("FASTGATE_PRIVATE_QUEUE", "1")
            .envs(env.iter().copied())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("fast-gate starts");
        Self(child, s.runtime().join("fastgate/queue/v1/leases"))
    }

    /// Kills its process group as a crash would, leaving its slice for the queue to clean up.
    pub(crate) fn crash(mut self) {
        self.1 = std::path::PathBuf::new();
    }

    /// Its exit code once it ends within `limit`; `None` for a signal.
    #[track_caller]
    pub(crate) fn ends(&mut self, limit: Duration) -> Option<i32> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if let Some(status) = self.0.try_wait().expect("waits") {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the run did not end within {limit:?}");
    }
}

/// Stops the slice of every lease in `leases`: a killed starter leaves its slice behind until the
/// next admission in that home, and a test's home is deleted before one comes.
pub(crate) fn stop_slices(leases: &std::path::Path) {
    let records = std::fs::read_dir(leases).into_iter().flatten().flatten();
    for entry in records.filter(|e| e.path().extension().is_some_and(|x| x == "run")) {
        let record: Value = std::fs::read(entry.path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Some(slice) = record["slice_dir"]
            .as_str()
            .and_then(|dir| fast_gate_queue::scope::Slice::from_dir(std::path::Path::new(dir)))
            .filter(|slice| record["slice"].as_str() == Some(slice.name.as_str()))
        {
            slice.stop();
        }
    }
}

/// Waits until `run`'s command has started.
pub(crate) fn launched(s: &Sample, run: &str) {
    let record = s
        .runtime()
        .join(format!("fastgate/queue/v1/leases/{run}.run"));
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let doc: Value = std::fs::read(&record)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if doc["stage"] == "running" {
            return;
        }
        assert!(Instant::now() < end, "run {run} never started: {doc}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Checks `doc` against the schema `fast-gate schema <path>` prints.
pub(crate) fn conforms(s: &Sample, path: &[&str], doc: &Value) {
    let (schema, out) = s.json(&[&["schema"], path].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = jsonschema::validator_for(&schema["schema"]).expect("a valid schema");
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{path:?}: {errors:?}\n{doc:#}");
}

pub(crate) fn queue(s: &Sample) -> Value {
    let (doc, out) = s.json(&["queue"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    doc["queue"].clone()
}

/// Waits until the queue shows `running` runs and `waiting` waiters.
pub(crate) fn settles(s: &Sample, running: usize, waiting: usize) -> Value {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let q = queue(s);
        let n = |k: &str| q[k].as_array().map_or(0, Vec::len);
        if n("running") == running && n("waiting") == waiting {
            return q;
        }
        assert!(
            Instant::now() < end,
            "the queue never showed {running} running and {waiting} waiting: {q:#}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Starts a run that takes every thread of the edit lane and holds it.
pub(crate) fn fill(s: &Sample) -> Bg {
    // The machine's online count also includes CPUs outside the test runner's affinity.
    // Keep those CPUs in reserve in this private fixture so the queue actually budgets the
    // caller's width. Clipping the ask alone would leave the rest of the machine's lane open.
    let host = queue(s)["machine"]["threads"].as_u64().expect("host CPUs");
    let own = u64::from(fast_gate_queue::machine::own_threads().expect("caller CPUs"));
    let reserve = host.saturating_sub(own);
    let policy = GLOBAL.replace("cpu = \"0\"", &format!("cpu = \"{reserve}\""));
    std::fs::write(s.home.path().join("fastgate/config.toml"), policy)
        .expect("fixture CPU reserve");
    let threads = queue(s)["budget"]["lane_threads"]
        .as_u64()
        .expect("threads")
        .to_string();
    let bg = Bg::start(
        s,
        &[
            "queue",
            "exec",
            "--edit",
            "--run",
            "full",
            "--threads",
            &threads,
            "--memory",
            "8MiB",
            "--",
            "sleep",
            "60",
        ],
    );
    settles(s, 1, 0);
    bg
}

pub(crate) fn wait_one(s: &Sample, run: &str) -> Bg {
    // Two threads: with the lane full, at most one is left outside it, so the run waits whatever
    // the machine's other load, and whether or not the full run's CPU was sampled yet.
    Bg::start(
        s,
        &[
            "queue",
            "exec",
            "--edit",
            "--run",
            run,
            "--threads",
            "2",
            "--memory",
            "8MiB",
            "--",
            "true",
        ],
    )
}
