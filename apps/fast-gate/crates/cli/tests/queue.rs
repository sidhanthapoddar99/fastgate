//! `fast-gate queue`: a run that fills the edit lane makes the next wait; the list, `why`, hold,
//! release and cancel steer them; `exec` passes the lease's width down, measures the run, and a
//! run inside another run takes no second share.

mod common;

use common::{Sample, code, stderr, stdout};
use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The edit lane is the whole budget and nothing is reserved, so edit runs ignore the machine's
/// other load and only fast-gate's own leases decide who waits.
const GLOBAL: &str =
    "[reserve]\ncpu = \"0\"\nmemory = \"0%\"\nmemory-floor = \"1MiB\"\nedit-lane = \"100%\"\n";

fn sample() -> Sample {
    let s = Sample::new();
    let home = s.home.path().join("fastgate");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::write(home.join("config.toml"), GLOBAL).expect("global config");
    s
}

/// A `fast-gate` started in the background, killed on drop with its run's slice.
struct Bg(Child, std::path::PathBuf);

impl Drop for Bg {
    /// Kills its whole process group: the command under the lease too, which outlives a killed
    /// `fast-gate` on purpose.
    fn drop(&mut self) {
        let group = format!("-{}", self.0.id());
        let _ = Command::new("kill").args(["-KILL", "--", &group]).status();
        let _ = self.0.wait();
        stop_slices(&self.1);
    }
}

impl Bg {
    fn start(s: &Sample, args: &[&str]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(args)
            .current_dir(s.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", s.home.path())
            .env("FASTGATE_HOME", s.home.path().join("fastgate"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("fast-gate starts");
        Self(child, s.home.path().join("fastgate/queue/v1/leases"))
    }

    /// Kills its process group as a crash would, leaving its slice for the queue to clean up.
    fn crash(mut self) {
        self.1 = std::path::PathBuf::new();
    }

    /// Its exit code once it ends within `limit`; `None` for a signal.
    fn ends(&mut self, limit: Duration) -> Option<i32> {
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
fn stop_slices(leases: &std::path::Path) {
    let sidecars = std::fs::read_dir(leases).into_iter().flatten().flatten();
    for entry in sidecars.filter(|e| e.path().extension().is_some_and(|x| x == "cgroup")) {
        let dir = std::fs::read_to_string(entry.path()).unwrap_or_default();
        if let Some(name) = std::path::Path::new(&dir).file_name() {
            for verb in ["stop", "revert"] {
                let _ = Command::new("systemctl")
                    .args(["--user", verb])
                    .arg(name)
                    .output();
            }
        }
    }
}

fn queue(s: &Sample) -> Value {
    let (doc, out) = s.json(&["queue"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    doc["queue"].clone()
}

/// Waits until the queue shows `running` runs and `waiting` waiters.
fn settles(s: &Sample, running: usize, waiting: usize) -> Value {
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

/// Starts a run that takes every thread of the budget and holds it.
fn fill(s: &Sample) -> Bg {
    let threads = queue(s)["budget"]["threads"]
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

fn wait_one(s: &Sample, run: &str) -> Bg {
    Bg::start(
        s,
        &[
            "queue",
            "exec",
            "--edit",
            "--run",
            run,
            "--threads",
            "1",
            "--memory",
            "8MiB",
            "--",
            "true",
        ],
    )
}

#[test]
fn a_full_budget_makes_the_next_run_wait_and_why_says_so() {
    let s = sample();
    let _full = fill(&s);
    let _next = wait_one(&s, "next");
    let q = settles(&s, 1, 1);
    assert_eq!(q["running"][0]["run"], "full");
    assert_eq!(q["waiting"][0]["run"], "next");
    assert_eq!(q["waiting"][0]["reason"]["kind"], "threads", "{q:#}");
    let (doc, out) = s.json(&["queue", "why", "next"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["why"][0]["state"], "waiting");
    let text = stdout(&s.run(&["queue"]));
    assert!(
        text.contains("running (1):") && text.contains("waiting (1):"),
        "{text}"
    );
}

#[test]
fn a_held_run_waits_after_room_frees_and_starts_once_released() {
    let s = sample();
    let mut full = fill(&s);
    let mut next = wait_one(&s, "next");
    settles(&s, 1, 1);
    assert_eq!(code(&s.run(&["queue", "hold", "next"])), 0);
    let (doc, out) = s.json(&["queue", "cancel", "full"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["cancel"][0]["state"], "running");
    assert_eq!(
        full.ends(Duration::from_secs(10)),
        Some(3),
        "SIGTERM ends the command; its starter cleans up and exits 3"
    );
    let q = settles(&s, 0, 1);
    assert_eq!(q["waiting"][0]["reason"]["kind"], "held", "{q:#}");
    let (doc, out) = s.json(&["queue", "release", "next"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["release"]["was_held"], true);
    assert_eq!(next.ends(Duration::from_secs(10)), Some(0));
}

#[test]
fn a_cancelled_waiter_exits_3_and_a_running_run_cannot_be_held() {
    let s = sample();
    let _full = fill(&s);
    let mut next = wait_one(&s, "next");
    settles(&s, 1, 1);
    let out = s.run(&["queue", "hold", "full"]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG8009]"),
        "{}",
        stderr(&out)
    );
    assert_eq!(code(&s.run(&["queue", "cancel", "next"])), 0);
    assert_eq!(next.ends(Duration::from_secs(10)), Some(3));
    settles(&s, 1, 0);
}

#[test]
fn a_run_id_already_in_the_queue_is_refused() {
    let s = sample();
    let _full = fill(&s);
    let out = s.run(&[
        "queue", "exec", "--edit", "--run", "full", "--memory", "8MiB", "--", "true",
    ]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG8016]"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn exec_passes_the_lease_width_down() {
    let s = sample();
    let line =
        "echo $CARGO_BUILD_JOBS $NEXTEST_TEST_THREADS $FASTGATE_LEASE_THREADS $FASTGATE_LEASE";
    let out = s.run(&[
        "queue",
        "exec",
        "--edit",
        "--run",
        "w",
        "--threads",
        "2",
        "--memory",
        "8MiB",
        "--",
        "sh",
        "-c",
        line,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(stdout(&out).starts_with("2 2 2 w\n"), "{}", stdout(&out));
}

#[test]
fn exec_measures_the_run_and_the_next_estimate_uses_its_peak() {
    let s = sample();
    let first = [
        "queue", "exec", "--json", "--edit", "--target", "m", "--", "true",
    ];
    let run = |args: &[&str]| -> (Value, std::process::Output) {
        let out = s.run(args);
        let doc = serde_json::from_slice(&out.stdout).expect("one JSON document");
        (doc, out)
    };
    let (doc, out) = run(&first);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        doc["exec"]["memory"],
        1u64 << 30,
        "no history: a GiB per thread"
    );
    let peak = doc["exec"]["measured"]["peak"]
        .as_u64()
        .expect("the run was measured");
    let (doc, _) = run(&first);
    let estimate = doc["exec"]["memory"].as_u64().expect("memory");
    assert!(
        estimate >= peak && estimate < 1 << 30,
        "peak {peak}, estimate {estimate}"
    );
}

#[test]
fn a_run_inside_a_lease_takes_no_second_share() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fast-gate");
    let out = s.run(&[
        "queue", "exec", "--edit", "--run", "outer", "--memory", "8MiB", "--", bin, "queue",
        "exec", "--json", "--run", "inner", "--memory", "8MiB", "--", "true",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let inner: Value = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter()
        .next()
        .expect("the inner run printed a document")
        .expect("JSON");
    assert_eq!(
        inner["exec"]["run"], "outer",
        "the inner run is the outer run's lease"
    );
    assert!(inner["exec"]["measured"].is_null());
    assert!(stdout(&out).contains("run outer ran"), "{}", stdout(&out));
}

#[test]
fn a_killed_runs_slice_is_stopped_when_its_lease_is_reclaimed() {
    let s = sample();
    let full = fill(&s);
    let sidecar = s.home.path().join("fastgate/queue/v1/leases/full.cgroup");
    let slice =
        std::path::PathBuf::from(std::fs::read_to_string(&sidecar).expect("the run's cgroup"));
    // The lease names its slice before systemd makes it.
    let end = Instant::now() + Duration::from_secs(5);
    while !slice.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(slice.exists(), "{}", slice.display());
    full.crash();
    // The killed command, a grandchild nobody waits on, lets go of the lease a moment later.
    settles(&s, 0, 0);
    let out = s.run(&["queue", "exec", "--edit", "--memory", "8MiB", "--", "true"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let end = Instant::now() + Duration::from_secs(3);
    while slice.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !slice.exists(),
        "the dead run's slice is gone: {}",
        slice.display()
    );
    assert!(!sidecar.exists());
}

#[test]
fn a_repository_with_no_config_is_a_project_too() {
    let s = sample();
    std::fs::remove_file(s.dir.path().join("fast-gate.toml")).expect("remove the config");
    let out = s.run(&[
        "queue", "exec", "--json", "--edit", "--memory", "8MiB", "--", "true",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    assert!(
        !doc["exec"]["project"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );
}
