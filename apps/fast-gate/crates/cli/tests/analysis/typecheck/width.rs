use super::{Sample, TSC, code, fixture, fs, git, units};
use serde_json::Value;
use std::collections::BTreeSet;

const CHILD_WITNESS: &str = r#"
case " $* " in
  *" --version "*|*" --showConfig "*|*" --listFilesOnly "*) ;;
  *) python3 - "$FASTGATE_LEASE" "$@" <<'PY'
import json
import os
import sys
import time
from pathlib import Path

witness = Path(os.environ["NATIVE_CHECK_OVERLAP"])
record = witness / (sys.argv[1] + ".new")
record.write_text(json.dumps({
    "cpus": sorted(os.sched_getaffinity(0)),
    "checkers": int(sys.argv[sys.argv.index("--checkers") + 1]),
    "go_width": os.environ.get("GOMAXPROCS"),
}))
record.rename(record.with_suffix(".started"))
deadline = time.monotonic() + 50
while not (witness / "release").is_file():
    if time.monotonic() >= deadline:
        raise SystemExit("the overlap barrier did not release")
    time.sleep(0.01)
PY
     test "$?" = 0 || exit 9 ;;
esac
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

binary, receipts, *projects = sys.argv[1:]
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
children = []
for index, project in enumerate(projects):
    with (receipts / f"child-{index}.json").open("w") as output:
        children.append(subprocess.Popen([binary, "typecheck", "web-types", "--json"],
            cwd=project, env=env, stdout=output))

def live_grants():
    queue = Path(os.environ["FASTGATE_PRIVATE_QUEUE"]) / "fastgate/queue"
    for path in queue.glob("v*/leases/*.json"):
        try:
            record = json.loads(path.read_text())
        except FileNotFoundError:
            continue
        if record["who"]["target"] == "typecheck":
            yield record["run"]

deadline = time.monotonic() + 12
overlap = []
while time.monotonic() < deadline:
    started = {path.stem for path in witness.glob("*.started")}
    overlap = sorted(started.intersection(live_grants()))
    if len(overlap) == len(children):
        break
    time.sleep(0.01)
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

fn assert_four_nested_typechecks_overlap(source_files: usize) {
    if crate::common::guard_off() {
        return;
    }
    let parent = crate::queue::sample();
    let children: Vec<_> = (0..4).map(|_| fixture()).collect();
    for child in &children {
        configure_child(child, source_files);
    }
    configure_parent(&parent, &children);
    let (doc, out) = parent.json(&["run", "outer"]);
    let children = child_reports(&parent);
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
        assert_tool_cpu_policy(&parent, lease, &mask);
        let run = fast_gate_queue::RunId::new(lease).unwrap();
        assert_eq!(
            store.tree(&run).expect("verifiable retirement"),
            fast_gate_queue::TreeState::Exited,
            "{child}"
        );
    }
}

fn assert_tool_cpu_policy(parent: &Sample, lease: &str, mask: &Value) {
    let path = parent
        .home
        .path()
        .join("witness")
        .join(format!("{lease}.started"));
    let tool: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(tool["cpus"], *mask, "tool {lease}: {tool}");
    assert_eq!(tool["checkers"], 1, "{tool}");
    assert_eq!(tool["go_width"], "1", "{tool}");
}
fn configure_child(child: &Sample, source_files: usize) {
    let root = child.dir.path();
    let config = root.join("fast-gate.toml");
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

fn configure_parent(parent: &Sample, children: &[Sample]) {
    let root = parent.dir.path();
    let reserve = crate::queue::GLOBAL.replace("99%", "0%");
    fs::write(parent.home.path().join("fastgate/config.toml"), reserve).unwrap();
    fs::write(root.join("drive.py"), PARENT).unwrap();
    let bin = serde_json::json!(env!("CARGO_BIN_EXE_fast-gate"));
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
command = ["python3", "drive.py", {bin}, {receipts}, {projects}]
timeout = "60s"
"#
    );
    fs::write(root.join("fast-gate.toml"), config).unwrap();
}

fn child_reports(parent: &Sample) -> Vec<Value> {
    (0..4)
        .map(|index| {
            let path = parent.home.path().join(format!("child-{index}.json"));
            fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_else(|| serde_json::json!({"missing_report": path}))
        })
        .collect()
}
