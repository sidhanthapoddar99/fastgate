//! `fast-gate queue`: a run that fills the edit lane makes the next wait; the list, `why`, hold,
//! release and cancel steer them; `exec` passes the lease's width down, measures the run, and a
//! run inside another run takes no second share but may claim connections.

mod cgroups;
mod claims;
mod exec;
#[path = "../../../queue/tests/common/held.rs"]
mod held;
mod homes;
mod orphans;
mod steer;

use crate::common::{EXEC_FIXTURE_MEMORY, Sample, code, stderr};
use serde_json::Value;
use std::io::{Read, Seek};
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

/// Resolve a payload's verified exec scope and slice from the manager and the kernel.
const OWNED_EXEC_SCOPE: &str = r#"
manager_runtime=${XDG_RUNTIME_DIR:-}
if [ ! -S "$manager_runtime/systemd/private" ]; then
    manager_runtime=/run/user/$(id -u)
fi
owned_unit() {
    fields=$(XDG_RUNTIME_DIR="$manager_runtime" systemctl --user show -p ControlGroup -p Description -- "${1##*/}") || return 1
    printf '%s\n' "$fields" | grep -Fqx "ControlGroup=$1" || return 1
    description=$(printf '%s\n' "$fields" | sed -n 's/^Description=//p')
    case "$description" in
        "fast-gate launch $FASTGATE_LEASE+"*.ack) printf '%s\n' "$description" ;;
        *) return 1 ;;
    esac
}
IFS= read -r own < /proc/self/cgroup
case "$own" in 0::/*/*.scope) own=${own#0::} ;; *) exit 5 ;; esac
group=${own%/*}
case "$group" in /*/*.slice) ;; *) exit 5 ;; esac
scope_owner=$(owned_unit "$own") || exit 5
test "$(owned_unit "$group")" = "$scope_owner" || exit 5
own=/sys/fs/cgroup$own
group=/sys/fs/cgroup$group
"#;

/// The directly owned CLI child and, for a held command, the payload's shutdown channel.
pub(crate) struct Bg {
    child: Child,
    gate: Option<held::Gate>,
    slice: held::SliceCleanup,
    output: std::fs::File,
}

impl Drop for Bg {
    fn drop(&mut self) {
        let held = self.gate.take().is_some();
        if !held || self.wait_for_exit(Duration::from_secs(5)).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Ok(Some(record)) = self.slice.read()
                && let Some((pid, start)) = record.supervisor
            {
                let _ = fast_gate_queue::machine::procs::signal_pinned(pid, start);
            }
        }
        // The slice guard runs after the processes have been shut down on either path.
        if std::thread::panicking() && self.output.rewind().is_ok() {
            let mut bytes = Vec::new();
            if self.output.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                eprintln!("{}", String::from_utf8_lossy(&bytes));
            }
        }
    }
}

impl Bg {
    pub(crate) fn start(s: &Sample, args: &[&str]) -> Self {
        Self::spawn(s, args, &[], Stdio::null(), None)
    }

    pub(crate) fn held(s: &Sample, args: &[&str], env: &[(&str, &str)]) -> Self {
        let (gate, input) = held::Gate::new();
        let mut bg = Self::spawn(s, args, env, input, Some(gate));
        bg.gate
            .as_mut()
            .expect("fixture gate")
            .ready_with_starter(&mut bg.child);
        bg.slice.remember();
        bg
    }

    fn spawn(
        s: &Sample,
        args: &[&str],
        env: &[(&str, &str)],
        input: Stdio,
        gate: Option<held::Gate>,
    ) -> Self {
        let run = args
            .windows(2)
            .find(|arg| arg[0] == "--run")
            .expect("fixture run")[1];
        let record = s
            .runtime()
            .join(format!("fastgate/queue/v1/leases/{run}.run"));
        let output = tempfile::tempfile_in(s.home.path()).expect("fixture report");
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
            .stdin(input)
            .stdout(output.try_clone().expect("fixture stdout"))
            .stderr(output.try_clone().expect("fixture stderr"))
            .spawn()
            .expect("fast-gate starts");
        Self {
            child,
            gate,
            slice: held::SliceCleanup::new(record),
            output,
        }
    }

    /// Simulate a crash without letting the normal supervisor retire the slice.
    pub(crate) fn crash(&mut self) {
        self.child.kill().expect("kill the starter");
        self.child.wait().expect("reap the starter");
        let proof = self.gate.as_mut().expect("held run").ready();
        proof.kill_launcher();
        proof.kill_payload();
        assert_eq!(
            fast_gate_queue::machine::procs::exited_within(&proof.payload, Duration::from_secs(4)),
            Ok(true)
        );
    }

    fn wait_for_exit(&mut self, limit: Duration) -> Option<std::process::ExitStatus> {
        let end = Instant::now() + limit;
        loop {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Its exit code once it ends within `limit`; `None` for a signal.
    #[track_caller]
    pub(crate) fn ends(&mut self, limit: Duration) -> Option<i32> {
        self.wait_for_exit(limit)
            .unwrap_or_else(|| panic!("the run did not end within {limit:?}"))
            .code()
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

/// The steering fixtures need two threads only when the caller can ask for them.
pub(crate) fn waiter_width() -> String {
    fast_gate_queue::machine::own_threads()
        .expect("fixture CPU allowance")
        .min(2)
        .to_string()
}

/// Starts a run that occupies the edit lane, or the whole budget on a one-CPU caller.
pub(crate) fn fill(s: &Sample) -> Bg {
    fill_with(s, &[])
}

fn fill_with(s: &Sample, env: &[(&str, &str)]) -> Bg {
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
        .max(1)
        .to_string();
    let bg = Bg::held(
        s,
        &[
            "queue",
            "exec",
            "--json",
            "--edit",
            "--run",
            "full",
            "--threads",
            &threads,
            "--memory",
            EXEC_FIXTURE_MEMORY,
            "--",
            "/bin/bash",
            "-c",
            &held::hold_script(),
        ],
        env,
    );
    settles(s, 1, 0);
    bg
}

pub(crate) fn wait_one(s: &Sample, run: &str) -> Bg {
    // A full lane leaves at most one thread outside it, and a single-CPU holder leaves none.
    Bg::start(
        s,
        &[
            "queue",
            "exec",
            "--edit",
            "--run",
            run,
            "--threads",
            &waiter_width(),
            "--memory",
            "64MiB",
            "--",
            "true",
        ],
    )
}

#[test]
fn a_held_fixture_retires_launcher_and_payload_on_unwind() {
    for systemd in [false, true] {
        let s = sample();
        let tools = tempfile::tempdir().expect("fallback tools");
        std::os::unix::fs::symlink("/usr/bin/git", tools.path().join("git")).expect("fixture git");
        let env = [("PATH", tools.path().to_str().expect("fixture path"))];
        let mode = if systemd { &[][..] } else { &env[..] };
        let mut proof = None;
        let mut slice = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut full = fill_with(&s, mode);
            slice = full.slice.dir().map(std::path::Path::to_path_buf);
            assert_eq!(slice.is_some(), systemd);
            if let Some(dir) = &slice {
                assert!(dir.try_exists().expect("inspect the live slice"));
            }
            proof = Some(full.gate.as_mut().expect("gate").ready().duplicate());
            panic!("injected holder assertion");
        }));
        let panic = result.expect_err("the injected assertion unwound");
        assert_eq!(
            panic.downcast_ref::<&str>().copied(),
            Some("injected holder assertion")
        );
        assert!(proof.expect("live launcher and payload").exited());
        if let Some(dir) = slice {
            assert!(!dir.try_exists().expect("inspect the retired slice"));
        }
    }
}

#[test]
fn a_crashed_holder_unlinks_its_slice_even_if_the_test_unwinds() {
    let s = sample();
    let mut full = fill(&s);
    let slice = full.slice.dir().expect("owned slice").to_path_buf();
    let crashed_slice = slice.clone();
    let unwind = std::panic::catch_unwind(move || {
        full.crash();
        assert!(
            crashed_slice
                .try_exists()
                .expect("inspect the crashed slice")
        );
        panic!("injected crash assertion");
    });
    let panic = unwind.expect_err("the injected assertion unwound");
    assert_eq!(
        panic.downcast_ref::<&str>().copied(),
        Some("injected crash assertion")
    );
    assert!(!slice.try_exists().expect("inspect the retired slice"));
}
