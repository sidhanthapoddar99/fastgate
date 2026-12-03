use super::{Sample, TSC, code, fixture, fs, git, units};
use serde_json::Value;
use std::collections::BTreeSet;

const CHILD_WITNESS: &str = r#"
case " $* " in
  *" --listFilesOnly "*) phase=preflight ;;
  *" --version "*) phase=version ;;
  *" --showConfig "*) phase=skip ;;
  *) phase=compile ;;
esac
if [ "$phase" != skip ]; then
python3 - "$phase" "$FASTGATE_LEASE" "$@" <<'PY'
import json
import os
import sys
import time
from pathlib import Path

witness = Path(os.environ["NATIVE_CHECK_OVERLAP"])
phase, lease, *args = sys.argv[1:]
record = witness / (lease + "." + phase)
temporary = record.with_suffix(".new")
temporary.write_text(json.dumps({
    "cpus": sorted(os.sched_getaffinity(0)),
    "checkers": int(args[args.index("--checkers") + 1]) if "--checkers" in args else None,
    "go_width": os.environ.get("GOMAXPROCS"),
}))
temporary.rename(record)
deadline = time.monotonic() + 50
while not (witness / "release").is_file():
    if phase != "compile" and (witness / phase).is_file():
        break
    if (witness / (lease + "." + phase + ".release")).is_file():
        break
    if time.monotonic() >= deadline:
        raise SystemExit("the overlap barrier did not release")
    time.sleep(0.01)
PY
test "$?" = 0 || exit 9
fi
"#;

const PARENT: &str = r#"
import json
import os
from pathlib import Path
import subprocess
import sys
import time

held = bytearray(96 << 20)
for offset in range(0, len(held), 4096):
    held[offset] = 1

binary, receipts, mode, *projects = sys.argv[1:]
receipts = Path(receipts)
allowed = sorted(os.sched_getaffinity(0))
if len(allowed) < 4:
    raise SystemExit("the fixture needs four CPUs in its inherited mask")
cpus = allowed[::2][:4] if len(allowed) >= 8 else allowed[:4]
os.sched_setaffinity(0, cpus)
(receipts / "parent-mask.json").write_text(json.dumps(cpus))
witness = receipts / "witness"
witness.mkdir()
env = dict(os.environ, NATIVE_CHECK_OVERLAP=str(witness))
if mode == "loan-refused":
    env["FG_TEST_CPU_LOAN_PROBE_FAILED"] = "1"
queue = Path(os.environ["FASTGATE_PRIVATE_QUEUE"]) / "fastgate/queue"

def start(index):
    with (receipts / f"child-{index}.json").open("w") as output:
        return subprocess.Popen([binary, "typecheck", "web-types", "--json"],
            cwd=projects[index], env=env, stdout=output)

def native_records(folder):
    for path in queue.glob(f"v*/{folder}/*.json"):
        try:
            record = json.loads(path.read_text())
        except FileNotFoundError:
            continue
        if record["who"]["target"] == "typecheck":
            yield record["run"], path

def wait_for(state, description):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if (seen := state()):
            return seen
        time.sleep(0.01)
    raise RuntimeError(description)

def arrivals(phase, count):
    paths = list(witness.glob("*." + phase))
    return paths if len(paths) == count else None

if mode in ("late", "late-inventory"):
    children = [start(0)]
    version, = wait_for(lambda: arrivals("version", 1), "the borrower never reached its version probe")
    version.with_suffix(".version.release").touch()
    inventory, = wait_for(lambda: arrivals("preflight", 1), "the borrower never ran preflight")
    if mode == "late":
        inventory.with_suffix(".preflight.release").touch()
        running, = wait_for(lambda: arrivals("compile", 1), "the compiler never started")
    else:
        running = inventory
    lease = running.stem
    record = next(path for run, path in native_records("leases") if run == lease)
    (receipts / "charged.json").write_text(record.with_suffix(".run").read_text())
    children.append(start(1))
    waiting, = wait_for(lambda: list(native_records("tickets")), "the peer never queued")
    peer = waiting[0]
    assert peer != lease and not (witness / (peer + ".version")).exists()
    running.with_name(running.name + ".release").touch()
    if mode == "late-inventory":
        # The peer keeps its base grant while the first worker reaches the compile.
        wait_for(lambda: (witness / (peer + ".version")).exists(),
            "the peer never started after the inventory retired")
        wait_for(lambda: (witness / (lease + ".compile")).exists(),
            "the borrower never reached its compile while the peer was live")
        assert children[0].poll() is None and children[1].poll() is None
    else:
        (witness / "version").touch()
        wait_for(lambda: (witness / (peer + ".preflight")).exists(),
            "the peer did not get the returned lanes")
    (witness / "release").touch()
else:
    children = [start(i) for i in range(len(projects))]
    wait_for(lambda: arrivals("version", len(children)), "not all children reached the version probe")
    (witness / "version").touch()
    wait_for(lambda: arrivals("preflight", len(children)), "not all children reached preflight")
    (witness / "preflight").touch()
    def overlapping():
        started = {path.stem for path in witness.glob("*.compile")}
        live = sorted(started.intersection(run for run, _ in native_records("leases")))
        return live if len(live) == len(children) else None
    overlap = wait_for(overlapping, "not all compilers overlapped")
    (receipts / "overlap.json").write_text(json.dumps(overlap))
    (witness / "release").touch()
exits = [child.wait() for child in children]
raise SystemExit(0 if not any(exits) and held[0] else 1)
"#;

#[test]
fn four_nested_small_typechecks_start_together_and_retire_cleanly() {
    assert_four_nested_typechecks_overlap(2);
}

#[test]
fn four_nested_medium_typechecks_start_together_and_retire_cleanly() {
    assert_four_nested_typechecks_overlap(256);
}

#[test]
fn a_lone_compiler_borrows_spare_lanes_and_returns_them_to_a_waiting_peer() {
    if crate::common::guard_off() {
        return;
    }
    let (parent, children, mask) = run_with_late_peer("late");
    let borrower = children[0]["lease"].as_str().unwrap();
    assert_tool_cpu_policy(&parent, borrower, "version", 1, &mask);
    assert_tool_cpu_policy(&parent, borrower, "preflight", 4, &mask);
    assert_tool_cpu_policy(&parent, borrower, "compile", 4, &mask);
}

#[test]
fn a_peer_queued_during_inventory_starts_before_the_borrowers_compile_retires() {
    if crate::common::guard_off() {
        return;
    }
    let (parent, children, mask) = run_with_late_peer("late-inventory");
    let borrower = children[0]["lease"].as_str().unwrap();
    assert_tool_cpu_policy(&parent, borrower, "preflight", 4, &mask);
    let compile = tool_witness(&parent, borrower, "compile");
    let width = compile["checkers"].as_u64().unwrap();
    assert!((1..4).contains(&width), "{compile}");
    assert_eq!(compile["cpus"], mask, "{compile}");
    assert_eq!(compile["go_width"], width.to_string(), "{compile}");
}

fn run_with_late_peer(mode: &str) -> (Sample, Vec<Value>, Value) {
    let parent = crate::queue::sample();
    let children: Vec<_> = (0..2).map(|_| fixture()).collect();
    for child in &children {
        configure_child(child, 256);
    }
    configure_parent(&parent, &children, mode);
    let (doc, out) = parent.json_env(&["run", "outer"], &[PARENT_MEMORY]);
    let children = child_reports(&parent, 2);
    assert_eq!(code(&out), 0, "{doc}\n{children:?}");
    let charged: Value =
        serde_json::from_slice(&fs::read(parent.home.path().join("charged.json")).unwrap())
            .unwrap();
    assert_eq!(charged["compiler_cpu"]["charged"]["extra"], 3, "{charged}");
    let mask: Value =
        serde_json::from_slice(&fs::read(parent.home.path().join("parent-mask.json")).unwrap())
            .unwrap();
    for child in &children {
        assert_eq!(child["exit_code"], 0, "{child}");
        assert_eq!(child["threads"], 1, "{child}");
        assert_eq!(child["units"][0]["checked"], 256, "{child}");
    }
    (parent, children, mask)
}

#[test]
fn an_unreadable_loan_probe_preserves_the_base_width_and_verdict() {
    if crate::common::guard_off() {
        return;
    }
    let parent = crate::queue::sample();
    let child = fixture();
    configure_child(&child, 256);
    configure_parent(&parent, std::slice::from_ref(&child), "loan-refused");
    let (doc, out) = parent.json_env(&["run", "outer"], &[PARENT_MEMORY]);
    let mut children = child_reports(&parent, 1);
    let child = children.pop().unwrap();
    assert_eq!(code(&out), 0, "{doc}\n{child}");
    assert_eq!(child["exit_code"], 0, "{child}");
    assert_eq!(child["units"][0]["checked"], 256, "{child}");
    let warnings = child["diagnostics"].as_array().unwrap();
    assert!(
        warnings.iter().any(|d| d["code"] == "FG8028"
            && d["severity"] == "warning"
            && d["cause"]
                .as_str()
                .unwrap_or("")
                .contains("no loan could be planned")),
        "{child}"
    );
    let mask: Value =
        serde_json::from_slice(&fs::read(parent.home.path().join("parent-mask.json")).unwrap())
            .unwrap();
    assert_tool_cpu_policy(
        &parent,
        child["lease"].as_str().unwrap(),
        "compile",
        1,
        &mask,
    );
}

#[test]
fn a_short_nested_compile_keeps_the_base_width_even_with_spare_cpu() {
    if crate::common::guard_off() {
        return;
    }
    let parent = crate::queue::sample();
    let child = fixture();
    configure_child(&child, 16);
    configure_parent(&parent, std::slice::from_ref(&child), "overlap");
    let (doc, out) = parent.json_env(&["run", "outer"], &[PARENT_MEMORY]);
    let reports = child_reports(&parent, 1);
    let report = &reports[0];
    assert_eq!(code(&out), 0, "{doc}\n{report}");
    assert_eq!(report["units"][0]["checked"], 16, "{report}");
    let mask: Value =
        serde_json::from_slice(&fs::read(parent.home.path().join("parent-mask.json")).unwrap())
            .unwrap();
    let lease = report["lease"].as_str().unwrap();
    assert_tool_cpu_policy(&parent, lease, "preflight", 1, &mask);
    assert_tool_cpu_policy(&parent, lease, "compile", 1, &mask);
}

fn assert_four_nested_typechecks_overlap(source_files: usize) {
    if crate::common::guard_off() {
        return;
    }
    let parent = crate::queue::sample();
    let children: Vec<_> = (0..4).map(|_| fixture()).collect();
    for child in &children {
        configure_child(child, source_files);
    }
    configure_parent(&parent, &children, "overlap");
    let (doc, out) = parent.json_env(&["run", "outer"], &[PARENT_MEMORY]);
    let children = child_reports(&parent, 4);
    assert_eq!(code(&out), 0, "{doc}\n{children:?}");
    let witness = fs::read(parent.home.path().join("overlap.json")).unwrap();
    let overlap: BTreeSet<String> = serde_json::from_slice(&witness).unwrap();
    assert_eq!(
        overlap.len(),
        4,
        "overlapping live starts {overlap:?}\n{children:?}"
    );
    let mask: Value =
        serde_json::from_slice(&fs::read(parent.home.path().join("parent-mask.json")).unwrap())
            .unwrap();
    let store = crate::common::interrupt::active_store(&parent.runtime().join("fastgate/queue"));
    for child in children {
        assert_eq!(child["exit_code"], 0, "{child}");
        assert_eq!(units(&child), ["web-types"], "{child}");
        assert_eq!(child["units"][0]["status"], "passed", "{child}");
        assert_eq!(child["units"][0]["checked"], source_files, "{child}");
        assert_eq!(child["threads"], 1, "{child}");
        assert_eq!(child["memory_bytes"], 768 << 20, "{child}");
        let lease = child["lease"].as_str().unwrap();
        assert!(overlap.contains(lease), "{child}");
        assert_tool_cpu_policy(&parent, lease, "preflight", 1, &mask);
        assert_tool_cpu_policy(&parent, lease, "compile", 1, &mask);
        let run = fastgate_queue::RunId::new(lease).unwrap();
        assert_eq!(
            store.tree(&run).expect("verifiable retirement"),
            fastgate_queue::TreeState::Exited,
            "{child}"
        );
    }
}

fn assert_tool_cpu_policy(parent: &Sample, lease: &str, phase: &str, width: u32, mask: &Value) {
    let tool = tool_witness(parent, lease, phase);
    assert_eq!(tool["cpus"], *mask, "tool {lease}: {tool}");
    if phase != "version" {
        assert_eq!(tool["checkers"], width, "{tool}");
    }
    assert_eq!(tool["go_width"], width.to_string(), "{tool}");
}

fn tool_witness(parent: &Sample, lease: &str, phase: &str) -> Value {
    let path = parent
        .home
        .path()
        .join("witness")
        .join(format!("{lease}.{phase}"));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn configure_child(child: &Sample, source_files: usize) {
    let root = child.dir.path();
    let config = root.join("fastgate.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{text}\n[share]\nmemory = '768MiB'\ncpu = '4'\n"),
    )
    .unwrap();
    let tsc = TSC.replace(r#""$PWD/a.ts" "$PWD/b.ts""#, r#""$PWD"/*.ts"#);
    fs::write(root.join("web/tsc"), format!("{CHILD_WITNESS}\n{tsc}")).unwrap();
    fs::write(root.join("web/a.ts"), "export const value = 2;\n").unwrap();
    for index in 2..source_files {
        fs::write(
            root.join(format!("web/source-{index}.ts")),
            "export const value = 3;\n",
        )
        .unwrap();
    }
    git(root, &["add", "--", "web"]);
}

const PARENT_MEMORY: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "4096");

fn configure_parent(parent: &Sample, children: &[Sample], mode: &str) {
    let root = parent.dir.path();
    let reserve = crate::queue::GLOBAL.replace("99%", "0%");
    fs::write(parent.home.path().join("fastgate/fastgate.toml"), reserve).unwrap();
    fs::write(root.join("drive.py"), PARENT).unwrap();
    let bin = serde_json::json!(env!("CARGO_BIN_EXE_fastgate"));
    let receipts = serde_json::json!(parent.home.path());
    let projects = children
        .iter()
        .map(|child| serde_json::json!(child.dir.path()).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let config = format!(
        r#"
[share]
memory = "4GiB"
cpu = "4"

[target.outer]
runner = "command"
threads = 4
command = ["python3", "drive.py", {bin}, {receipts}, "{mode}", {projects}]
timeout = "60s"
"#
    );
    fs::write(root.join("fastgate.toml"), config).unwrap();
}

fn child_reports(parent: &Sample, count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| {
            let path = parent.home.path().join(format!("child-{index}.json"));
            fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_else(|| serde_json::json!({"missing_report": path}))
        })
        .collect()
}
