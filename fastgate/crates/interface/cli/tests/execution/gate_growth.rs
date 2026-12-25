//! A gate that started narrow takes the cores and memory that come free while its tests run,
//! after any run that already waits for room.

use crate::common::busy::piped;
use crate::common::{Sample, assert_json_exit, commit, document, fixture, guard_off};
use fastgate_base::test_wait::until;
use serde_json::Value;
use std::path::Path;
use std::process::Child;

const COLD: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "256");
const PER_THREAD: (&str, &str) = ("FG_TEST_THREAD_MEMORY_MIB", "512");
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

struct Running(Option<Child>);

impl Running {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn wait(mut self) -> std::process::Output {
        self.0
            .take()
            .expect("child")
            .wait_with_output()
            .expect("child ends")
    }

    fn assert_alive(&mut self, label: &str) {
        let Some(child) = self.0.as_mut() else {
            return;
        };
        if let Some(status) = child.try_wait().expect("poll child") {
            let out = self.0.take().unwrap().wait_with_output().expect("output");
            panic!(
                "{label} exited early ({status})\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn parallel_project(machine: &str) -> Sample {
    let mut custom = String::new();
    for name in NAMES {
        custom.push_str(&format!(
            "  {name}: {{ type: test, run: [sh, -c, 'touch {name}-started; while [ ! -e go ]; do sleep 0.02; done'], reads: [] }}\n"
        ));
    }
    let api =
        format!("paths: ['**']\nlint: false\nformat: false\ntypecheck: false\ncustom:\n{custom}");
    let ignored = "/*-started\n/go\n/peer-*\n/waiter-*\n";
    let sample = Sample::with_config(&[
        ("boundaries/api.yaml", api.as_str()),
        (".fastignore", ignored),
    ]);
    sample.machine(machine);
    sample.write(".gitignore", ignored);
    commit(sample.dir.path(), "parallel gate growth fixture");
    sample
}

fn rust_project(machine: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let source = format!(
        r#"
fn hold(name: &str) {{
    let root = std::path::Path::new({root:?});
    std::fs::write(root.join(format!("{{name}}-started")), "").unwrap();
    while !root.join("go").exists() {{
        std::thread::sleep(std::time::Duration::from_millis(20));
    }}
}}
#[test] fn a() {{ hold("a"); }}
#[test] fn b() {{ hold("b"); }}
#[test] fn c() {{ hold("c"); }}
#[test] fn d() {{ hold("d"); }}
"#
    );
    sample.write("src/lib.rs", &source);
    sample.write(
        "Cargo.toml",
        "[package]\nname = 'grows'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    fixture::lock(root, "grows");
    let ignored = "/*-started\n/go\n/peer-*\n/target\n";
    sample.config(&[
        (
            "boundaries/app.yaml",
            "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
             test: { unit: { programs: [lib] } }\n",
        ),
        (".fastignore", ignored),
    ]);
    sample.machine(machine);
    sample.write(".gitignore", ignored);
    commit(root, "single rust gate growth fixture");
    sample
}

fn hold_threads(sample: &Sample, threads: &str, prefix: &str) -> Running {
    let script = format!("touch {prefix}-up; while [ ! -e {prefix}-done ]; do sleep 0.02; done");
    Running::new(piped(
        sample
            .kept_command()
            .args([
                "queue",
                "exec",
                "--threads",
                threads,
                "--memory",
                "512MiB",
                "--",
                "sh",
                "-c",
                &script,
            ])
            .envs([COLD, PER_THREAD]),
    ))
}

fn started_count(root: &Path) -> usize {
    NAMES
        .iter()
        .filter(|name| root.join(format!("{name}-started")).exists())
        .count()
}

fn queue_doc(sample: &Sample) -> Value {
    let out = sample
        .kept_command()
        .args(["queue", "--json"])
        .output()
        .expect("queue runs");
    assert_json_exit(&out, 0)
}

fn widths(doc: &Value) -> Vec<(&str, u64, u64)> {
    doc["widths"]["entries"]
        .as_array()
        .expect("widths entries")
        .iter()
        .map(|entry| {
            (
                entry["kind"].as_str().expect("kind"),
                entry["threads"].as_u64().expect("threads"),
                entry["memory_bytes"].as_u64().expect("memory_bytes"),
            )
        })
        .collect()
}

fn started_width(entries: &[(&str, u64, u64)]) -> (u64, u64) {
    let &(_, threads, memory) = entries
        .iter()
        .find(|&&(kind, _, _)| kind == "started")
        .expect("started width");
    (threads, memory)
}

#[test]
fn a_gate_grows_in_cores_and_memory_when_other_work_ends() {
    if guard_off() {
        return;
    }
    let sample = parallel_project("cpu=8 memory=8192MiB");
    let root = sample.dir.path();
    let mut peer = hold_threads(&sample, "7", "peer");
    until("peer holds seven threads", || {
        peer.assert_alive("peer");
        root.join("peer-up").exists()
    });

    let mut gate = Running::new(piped(
        sample
            .kept_command()
            .args(["gate", "--all", "--json"])
            .envs([COLD, PER_THREAD]),
    ));
    until("first target runs on one thread", || {
        gate.assert_alive("gate");
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(peer.wait().status.success());

    until("gate grows to run all four targets side by side", || {
        gate.assert_alive("gate");
        started_count(root) == 4
    });
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait());
    assert_eq!(exit, 0, "{doc}");
    let entries = widths(&doc);
    let (first_threads, first_memory) = started_width(&entries);
    assert_eq!(first_threads, 1, "{entries:?}: {doc}");
    assert!(
        entries
            .iter()
            .any(|&(kind, threads, memory)| kind == "changed"
                && threads >= 4
                && memory > first_memory),
        "expected growth in both threads and memory: {entries:?}\n{doc}"
    );
}

#[test]
fn a_gate_with_one_rust_target_grows_while_its_cases_run() {
    if guard_off() {
        return;
    }
    let sample = rust_project("cpu=8 memory=16384MiB");
    let root = sample.dir.path();
    let rust_cold = ("FG_TEST_COLD_MEMORY_MIB", "2048");
    let rust_each = ("FG_TEST_THREAD_MEMORY_MIB", "2048");
    let mut peer = hold_threads(&sample, "7", "peer");
    until("peer holds seven threads", || {
        peer.assert_alive("peer");
        root.join("peer-up").exists()
    });

    let mut gate = Running::new(piped(
        sample
            .kept_command()
            .args(["gate", "--all", "--json"])
            .envs(fixture::tool_homes())
            .envs([rust_cold, rust_each]),
    ));
    until("first Rust case runs on one thread", || {
        gate.assert_alive("gate");
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(peer.wait().status.success());

    until("gate grows to run all four Rust cases at once", || {
        gate.assert_alive("gate");
        started_count(root) == 4
    });
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait());
    assert_eq!(exit, 0, "{doc}");
    let entries = widths(&doc);
    let (first_threads, first_memory) = started_width(&entries);
    assert_eq!(first_threads, 1, "{entries:?}: {doc}");
    assert!(
        entries
            .iter()
            .any(|&(kind, threads, memory)| kind == "changed"
                && threads >= 4
                && memory > first_memory),
        "expected growth in both threads and memory: {entries:?}\n{doc}"
    );
}

#[test]
fn a_waiting_run_gets_its_place_before_a_gate_grows() {
    if guard_off() {
        return;
    }
    let sample = parallel_project("cpu=8 memory=8192MiB");
    let root = sample.dir.path();
    let mut peer = hold_threads(&sample, "7", "peer");
    until("peer holds seven threads", || {
        peer.assert_alive("peer");
        root.join("peer-up").exists()
    });

    let mut gate = Running::new(piped(
        sample
            .kept_command()
            .args(["gate", "--all", "--json"])
            .envs([COLD, PER_THREAD]),
    ));
    until("first target runs on one thread", || {
        gate.assert_alive("gate");
        started_count(root) == 1
    });

    let mut waiter = hold_threads(&sample, "7", "waiter");
    until("second run waits in the queue", || {
        waiter.assert_alive("waiter");
        queue_doc(&sample)["queue"]["waiting"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    });

    sample.write("peer-done", "");
    assert!(peer.wait().status.success());

    until("waiting run gets its seven threads first", || {
        waiter.assert_alive("waiter");
        root.join("waiter-up").exists()
    });
    assert_eq!(
        started_count(root),
        1,
        "gate grew before the waiting run got its threads"
    );

    sample.write("waiter-done", "");
    assert!(waiter.wait().status.success());

    until("gate grows once the waiting run ends", || {
        gate.assert_alive("gate");
        started_count(root) == 4
    });
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait());
    assert_eq!(exit, 0, "{doc}");
    let entries = widths(&doc);
    let (first_threads, first_memory) = started_width(&entries);
    assert_eq!(first_threads, 1, "{entries:?}: {doc}");
    assert!(
        entries
            .iter()
            .any(|&(kind, threads, memory)| kind == "changed"
                && threads >= 4
                && memory > first_memory),
        "expected growth after waiter ended: {entries:?}\n{doc}"
    );
}

#[test]
fn a_later_gate_rung_keeps_the_growth_of_an_earlier_one() {
    if guard_off() {
        return;
    }
    let mut custom = String::new();
    for name in NAMES {
        custom.push_str(&format!(
            "  {name}: {{ type: test, run: [sh, -c, 'touch {name}-started; while [ ! -e go ]; do sleep 0.02; done'], reads: [] }}\n"
        ));
    }
    custom.push_str(
        "  after: { type: check, run: [sh, -c, 'echo \"$FASTGATE_LEASE_THREADS $FASTGATE_LEASE_MEMORY\" > after-grant'], reads: [] }\n",
    );
    let api =
        format!("paths: ['**']\nlint: false\nformat: false\ntypecheck: false\ncustom:\n{custom}");
    let ignored = "/*-started\n/go\n/peer-*\n/after-grant\n";
    let sample = Sample::with_config(&[
        ("boundaries/api.yaml", api.as_str()),
        (".fastignore", ignored),
    ]);
    sample.machine("cpu=8 memory=8192MiB");
    sample.write(".gitignore", ignored);
    commit(sample.dir.path(), "later rung keeps growth fixture");
    let root = sample.dir.path();

    let mut peer = hold_threads(&sample, "7", "peer");
    until("peer holds seven threads", || {
        peer.assert_alive("peer");
        root.join("peer-up").exists()
    });

    let mut gate = Running::new(piped(
        sample
            .kept_command()
            .args(["gate", "--all", "--json"])
            .envs([COLD, PER_THREAD]),
    ));
    until("first target runs on one thread", || {
        gate.assert_alive("gate");
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(peer.wait().status.success());

    until("gate grows to run all four targets side by side", || {
        gate.assert_alive("gate");
        started_count(root) == 4
    });
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait());
    assert_eq!(exit, 0, "{doc}");
    let after = std::fs::read_to_string(root.join("after-grant")).expect("check rung ran");
    let (threads, memory) = after.trim().split_once(' ').expect("threads and memory");
    let threads: u64 = threads.parse().expect("threads");
    let memory: u64 = memory.parse().expect("memory");
    let entries = widths(&doc);
    let (first_threads, first_memory) = started_width(&entries);
    assert_eq!(first_threads, 1, "{entries:?}: {doc}");
    assert!(
        threads >= 4 && memory > first_memory,
        "later check rung lost earlier growth: threads={threads} memory={memory} first=({first_threads}, {first_memory}) entries={entries:?}"
    );
    assert!(
        entries.last().is_some_and(|&(_, last, _)| last >= 4),
        "gate dropped back to 1 after tests: {entries:?}"
    );
}

#[test]
fn a_waiting_run_starts_between_gate_steps_when_the_first_step_grew() {
    if guard_off() {
        return;
    }
    let mut custom = String::new();
    for name in NAMES {
        custom.push_str(&format!(
            "  {name}: {{ type: test, run: [sh, -c, 'touch {name}-started; while [ ! -e go ]; do sleep 0.02; done'], reads: [] }}\n"
        ));
    }
    custom.push_str(
        "  after: { type: check, run: [sh, -c, 'while [ ! -e waiter-up ]; do sleep 0.02; done; echo \"$FASTGATE_LEASE_THREADS\" > after-threads'], reads: [] }\n",
    );
    let api =
        format!("paths: ['**']\nlint: false\nformat: false\ntypecheck: false\ncustom:\n{custom}");
    let ignored = "/*-started\n/go\n/peer-*\n/waiter-*\n/after-threads\n";
    let sample = Sample::with_config(&[
        ("boundaries/api.yaml", api.as_str()),
        (".fastignore", ignored),
    ]);
    sample.machine("cpu=8 memory=8192MiB");
    sample.write(".gitignore", ignored);
    commit(sample.dir.path(), "waiter between gate steps fixture");
    let root = sample.dir.path();

    let mut peer = hold_threads(&sample, "7", "peer");
    until("peer holds seven threads", || {
        peer.assert_alive("peer");
        root.join("peer-up").exists()
    });

    let mut gate = Running::new(piped(
        sample
            .kept_command()
            .args(["gate", "--all", "--json"])
            .envs([COLD, PER_THREAD]),
    ));
    until("first target runs on one thread", || {
        gate.assert_alive("gate");
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(peer.wait().status.success());

    until("gate grows to run all four targets side by side", || {
        gate.assert_alive("gate");
        started_count(root) == 4
    });

    // While step 1 holds 4 threads, a 7-thread run waits; when step 1 ends, the gate returns its
    // growth so the waiting run starts before step 2 runs.
    let mut waiter = hold_threads(&sample, "7", "waiter");
    until("waiter is in the queue", || {
        waiter.assert_alive("waiter");
        queue_doc(&sample)["queue"]["waiting"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    });

    sample.write("go", "");
    until("waiting run starts once step 1 ends", || {
        waiter.assert_alive("waiter");
        gate.assert_alive("gate");
        root.join("waiter-up").exists()
    });
    sample.write("waiter-done", "");
    assert!(waiter.wait().status.success());

    let (doc, exit) = document(&gate.wait());
    assert_eq!(exit, 0, "{doc}");
    let after = std::fs::read_to_string(root.join("after-threads")).expect("check rung ran");
    assert_eq!(after.trim(), "1", "second step returned to initial grant");
}
