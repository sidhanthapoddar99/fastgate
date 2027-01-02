//! A gate that started narrow takes the cores and memory that come free while its tests run,
//! after any run that already waits for room.

mod recovery;
mod small;

use crate::common::busy::{Running, piped, until_beside, until_beside_all};
use crate::common::kinds::kind;
use crate::common::{Sample, assert_json_exit, commit, document, fixture, guard_off};
use serde_json::Value;
use std::path::Path;

const COLD: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "256");
const PER_THREAD: (&str, &str) = ("FG_TEST_THREAD_MEMORY_MIB", "512");
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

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

fn rust_cases(sample: &Sample) {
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
}

fn rust_project(machine: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    rust_cases(&sample);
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
    piped(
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
    )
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
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs([COLD, PER_THREAD]),
    );
    until_beside(&mut gate, "first target runs on one thread", || {
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "gate grows to run all four targets side by side",
        || started_count(root) == 4,
    );
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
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
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs(fixture::tool_homes())
            .envs([rust_cold, rust_each]),
    );
    until_beside(&mut gate, "first Rust case runs on one thread", || {
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "gate grows to run all four Rust cases at once",
        || started_count(root) == 4,
    );
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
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
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs([COLD, PER_THREAD]),
    );
    until_beside(&mut gate, "first target runs on one thread", || {
        started_count(root) == 1
    });

    let mut waiter = hold_threads(&sample, "7", "waiter");
    until_beside(&mut waiter, "second run waits in the queue", || {
        queue_doc(&sample)["queue"]["waiting"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut waiter,
        "waiting run gets its seven threads first",
        || root.join("waiter-up").exists(),
    );
    assert_eq!(
        started_count(root),
        1,
        "gate grew before the waiting run got its threads"
    );

    sample.write("waiter-done", "");
    assert!(
        waiter
            .wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(&mut gate, "gate grows once the waiting run ends", || {
        started_count(root) == 4
    });
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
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
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs([COLD, PER_THREAD]),
    );
    until_beside(&mut gate, "first target runs on one thread", || {
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "gate grows to run all four targets side by side",
        || started_count(root) == 4,
    );
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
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
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs([COLD, PER_THREAD]),
    );
    until_beside(&mut gate, "first target runs on one thread", || {
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "gate grows to run all four targets side by side",
        || started_count(root) == 4,
    );

    // While step 1 holds 4 threads, a 7-thread run waits; when step 1 ends, the gate returns its
    // growth so the waiting run starts before step 2 runs.
    let mut waiter = hold_threads(&sample, "7", "waiter");
    until_beside(&mut waiter, "waiter is in the queue", || {
        queue_doc(&sample)["queue"]["waiting"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    });

    sample.write("go", "");
    until_beside_all(
        &mut [&mut *waiter, &mut *gate],
        "waiting run starts once step 1 ends",
        || root.join("waiter-up").exists(),
    );
    sample.write("waiter-done", "");
    assert!(
        waiter
            .wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
    assert_eq!(exit, 0, "{doc}");
    let after = std::fs::read_to_string(root.join("after-threads")).expect("check rung ran");
    assert_eq!(after.trim(), "1", "second step returned to initial grant");
}

fn python_native_project(machine: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let ruff_path = root.join("tools/ruff");
    let mypy_path = root.join("tools/mypy");
    let ruff = format!(
        r#"
case "$1" in --version) echo 'ruff 0.17.6'; exit 0 ;; esac
checked=$(for path in "$@"; do [ -e "$path" ] && find "$path" -name '*.py'; done)
case "$*" in *--show-files*) echo "$checked"; exit 0 ;; esac
name=$(basename "$(pwd)")
touch {root:?}/lint-$name-started
while [ ! -e {root:?}/lint-go ]; do sleep 0.02; done
for file in $checked; do
    echo "[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: $file" >&2
done
set -- $checked
echo "[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked $# files in: 1ms" >&2
echo '[]'
"#
    );
    let mypy = format!(
        r#"
case "$1" in --version) echo 'mypy 2.4.0 (compiled: yes)'; exit 0 ;; esac
name=$(basename "$(pwd)")
touch {root:?}/tc-$name-started
while [ ! -e {root:?}/tc-go ]; do sleep 0.02; done
echo "LOG:  Found source: BuildSource(path='app.py', module='app', has_text=False, base_dir=None, followed=False)" >&2
echo "LOG:  Loaded graph with 1 nodes (0.01 sec)" >&2
echo "LOG:  Build finished in 0.01 seconds with 1 modules, and 0 errors" >&2
exit 0
"#
    );
    let languages = format!(
        "\
tools:
  lint: {{ name: ruff, version: 0.17.6, run: [sh, {ruff_path:?}] }}
  typecheck: {{ name: mypy, version: 2.4.0, run: [sh, {mypy_path:?}] }}
"
    );
    let ignored = "/lint-*\n/tc-*\n/peer-*\n";
    let mut files: Vec<(String, String)> = vec![
        ("languages/python.yaml".into(), languages),
        (".fastignore".into(), ignored.into()),
    ];
    for name in NAMES {
        let extra = if name == "a" {
            "custom:\n  ok: { type: test, run: ['true'], reads: [] }\n"
        } else {
            ""
        };
        files.push((
            format!("boundaries/{name}.yaml"),
            format!("language: python\npaths: ['{name}/**']\nformat: false\ntest: false\n{extra}"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, body)| (path.as_str(), body.as_str()))
        .collect();
    sample.config(&refs);
    sample.write("tools/ruff", &ruff);
    sample.write("tools/mypy", &mypy);
    for name in NAMES {
        sample.write(
            &format!("{name}/pyproject.toml"),
            "[tool.ruff]\n[tool.mypy]\n",
        );
        sample.write(&format!("{name}/app.py"), "x: int = 1\n");
    }
    sample.write(".gitignore", ignored);
    sample.machine(machine);
    commit(sample.dir.path(), "python native growth fixture");
    sample
}

fn prefixed_started_count(root: &Path, prefix: &str) -> usize {
    NAMES
        .iter()
        .filter(|name| root.join(format!("{prefix}-{name}-started")).exists())
        .count()
}

#[test]
fn a_gate_lint_and_typecheck_grow_in_cores_and_memory() {
    if guard_off() {
        return;
    }
    let sample = python_native_project("cpu=8 memory=32768MiB");
    for name in NAMES {
        sample.write(&format!("{name}/app.py"), "x: int = 2\n");
    }
    let root = sample.dir.path();
    let cold = ("FG_TEST_COLD_MEMORY_MIB", "4096");
    let each = ("FG_TEST_THREAD_MEMORY_MIB", "4096");
    let mut peer = hold_threads(&sample, "7", "peer");
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            // A smaller outer cgroup would leave less than 16 GiB for the four typecheck units.
            .envs([cold, each, crate::common::FIXED_QUEUE]),
    );
    until_beside(&mut gate, "first lint unit runs on one thread", || {
        prefixed_started_count(root, "lint") == 1
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "lint rung grows to start another unit side by side",
        || prefixed_started_count(root, "lint") >= 2,
    );
    sample.write("lint-go", "");

    until_beside(
        &mut gate,
        "typecheck rung runs all four units side by side",
        || prefixed_started_count(root, "tc") == 4,
    );
    sample.write("tc-go", "");

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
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
        "expected growth during native rungs: {entries:?}\n{doc}"
    );
}

#[test]
fn a_standalone_typecheck_grows_in_cores_and_memory() {
    if guard_off() {
        return;
    }
    let sample = python_native_project("cpu=8 memory=32768MiB");
    for name in NAMES {
        sample.write(&format!("{name}/app.py"), "x: int = 2\n");
    }
    let root = sample.dir.path();
    let cold = ("FG_TEST_COLD_MEMORY_MIB", "4096");
    let each = ("FG_TEST_THREAD_MEMORY_MIB", "4096");
    let mut peer = hold_threads(&sample, "7", "peer");
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut check = piped(
        sample
            .kept_command()
            // A smaller outer cgroup would give four of eight threads less than 16 GiB.
            .envs([crate::common::FIXED_QUEUE, cold, each])
            .args(["run", "--only", "types", "--delta", "HEAD", "--json"]),
    );
    until_beside(
        &mut check,
        "first typecheck unit runs on one thread",
        || prefixed_started_count(root, "tc") == 1,
    );

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut check,
        "typecheck grows to run all four units side by side",
        || prefixed_started_count(root, "tc") == 4,
    );
    sample.write("tc-go", "");

    let (doc, exit) = document(&check.wait_with_output().expect("child ends"));
    assert_eq!(exit, 0, "{doc}");
}

#[test]
fn a_gate_rung_commands_grow_in_cores_and_memory() {
    if guard_off() {
        return;
    }
    let mut custom = String::new();
    for name in NAMES {
        custom.push_str(&format!(
            "  {name}: {{ type: check, run: [sh, -c, 'touch {name}-started; while [ ! -e go ]; do sleep 0.02; done'], reads: [] }}\n"
        ));
    }
    custom.push_str("  ok: { type: test, run: ['true'], reads: [] }\n");
    let api =
        format!("paths: ['**']\nlint: false\nformat: false\ntypecheck: false\ncustom:\n{custom}");
    let ignored = "/*-started\n/go\n/peer-*\n";
    let sample = Sample::with_config(&[
        ("boundaries/api.yaml", api.as_str()),
        (".fastignore", ignored),
    ]);
    sample.machine("cpu=8 memory=8192MiB");
    sample.write(".gitignore", ignored);
    commit(sample.dir.path(), "gate rung commands growth fixture");
    let root = sample.dir.path();

    let mut peer = hold_threads(&sample, "7", "peer");
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs([COLD, PER_THREAD]),
    );
    until_beside(&mut gate, "first check command runs on one thread", || {
        started_count(root) == 1
    });

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "check rung grows to run all four commands side by side",
        || started_count(root) == 4,
    );
    sample.write("go", "");

    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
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
        "expected growth during check rung commands: {entries:?}\n{doc}"
    );
    let width = kind(&doc, "checks")["width"]
        .as_u64()
        .expect("check commands width");
    assert!(
        width >= 4,
        "check rung reported narrow width {width}: {doc}"
    );
}

#[test]
fn queue_and_status_show_a_grown_gates_threads_and_memory() {
    if guard_off() {
        return;
    }
    let sample = parallel_project("cpu=8 memory=8192MiB");
    let root = sample.dir.path();
    let mut peer = hold_threads(&sample, "7", "peer");
    until_beside(&mut peer, "peer holds seven threads", || {
        root.join("peer-up").exists()
    });

    let mut gate = piped(
        sample
            .kept_command()
            .args(["run", "--json"])
            .envs([COLD, PER_THREAD]),
    );
    until_beside(&mut gate, "first target runs on one thread", || {
        started_count(root) == 1
    });

    let before = queue_doc(&sample);
    let gate_row = |doc: &Value| {
        doc["queue"]["running"]
            .as_array()
            .expect("running")
            .iter()
            .find(|row| row["target"] == "run:kinds")
            .expect("gate row")
            .clone()
    };
    let narrow = gate_row(&before);
    let before_threads = narrow["threads"].as_u64().expect("threads");
    let before_memory = narrow["memory"].as_u64().expect("memory");
    assert_eq!(before_threads, 1, "{before}");

    sample.write("peer-done", "");
    assert!(
        peer.wait_with_output()
            .expect("child ends")
            .status
            .success()
    );

    until_beside(
        &mut gate,
        "gate grows to run all four targets side by side",
        || started_count(root) == 4,
    );

    let after = queue_doc(&sample);
    let grown = gate_row(&after);
    let grown_threads = grown["threads"].as_u64().expect("grown threads");
    let grown_memory = grown["memory"].as_u64().expect("grown memory");
    assert!(
        grown_threads >= 4 && grown_memory > before_memory,
        "queue JSON did not show grown gate: before=({before_threads}, {before_memory}) after={grown}"
    );

    let text_out = sample
        .kept_command()
        .args(["queue"])
        .output()
        .expect("queue text runs");
    assert!(text_out.status.success());
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        text.contains(&format!(" {grown_threads} allowed now,")),
        "queue text did not show {grown_threads} threads:\n{text}"
    );

    let status_out = sample
        .kept_command()
        .args(["status", "--machine", "--json"])
        .output()
        .expect("status runs");
    let status = assert_json_exit(&status_out, 0);
    let status_gate = status["status"]["queue"]["running"]
        .as_array()
        .expect("status running")
        .iter()
        .find(|row| {
            row["target"]
                .as_str()
                .is_some_and(|t| t.ends_with(" checks"))
        })
        .expect("gate in status");
    assert_eq!(status_gate["threads"], grown_threads, "{status}");
    assert_eq!(status_gate["memory"], grown_memory, "{status}");
    let share = &status["status"]["share"];
    assert!(
        share["threads_granted"].as_u64().unwrap_or(0) >= grown_threads
            && share["memory_granted"].as_u64().unwrap_or(0) >= grown_memory,
        "status share did not reflect grown gate: {share}"
    );

    sample.write("go", "");
    let (doc, exit) = document(&gate.wait_with_output().expect("child ends"));
    assert_eq!(exit, 0, "{doc}");
    let width = kind(&doc, "tests")["width"]
        .as_u64()
        .expect("test rung width");
    assert!(width >= 4, "test rung reported narrow width {width}: {doc}");
}

#[test]
fn one_idle_final_check_leaves_the_rest_of_the_run_to_a_waiter() {
    if guard_off() {
        return;
    }
    let sample = parallel_project("cpu=4 memory=8192MiB");
    let root = sample.dir.path();
    let file = ".fastgate/boundaries/api.yaml";
    let mut api = std::fs::read_to_string(root.join(file)).expect("fixture");
    api.push_str(
        "  after: { type: check, run: [sh, -c, 'touch last-started; while [ ! -e waiter-up ]; do sleep 0.02; done'], reads: [], limit: 8s }\n",
    );
    sample.write(file, &api);
    commit(root, "one check after four tests");
    sample.write("go", "");
    let mut run = piped(sample.kept_command().args(["run", "--json"]).envs([
        COLD,
        PER_THREAD,
        ("FG_TEST_BUSY_CORES", "0 0"),
    ]));
    until_beside(&mut run, "one final check", || {
        root.join("last-started").exists()
    });
    let mut waiter = hold_threads(&sample, "3", "waiter");
    until_beside_all(
        &mut [&mut *run, &mut *waiter],
        "the waiter starts before the last check ends",
        || root.join("waiter-up").exists(),
    );
    sample.write("waiter-done", "");
    assert!(waiter.wait_with_output().unwrap().status.success());
    let (doc, exit) = document(&run.wait_with_output().unwrap());
    assert_eq!(exit, 0, "{doc}");
    let entries = widths(&doc);
    assert_eq!(started_width(&entries).0, 4, "{entries:?}");
    assert!(
        entries.iter().any(|&(_, width, _)| width == 1),
        "{entries:?}"
    );
}
