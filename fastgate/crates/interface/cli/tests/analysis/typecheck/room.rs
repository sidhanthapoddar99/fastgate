//! The memory of type checks that a command of another run starts.

use super::{WEB, code, fixture, fs, units};
use serde_json::Value;

#[test]
fn four_typechecks_have_room_under_a_four_gib_parent_that_uses_memory() {
    if crate::common::guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("web/a.ts"), "export const value = 2;\n").unwrap();
    fs::write(root.join("drive.py"), r#"
import subprocess
import sys
from pathlib import Path

held = bytearray(96 * 1024 * 1024)
for offset in range(0, len(held), 4096):
    held[offset] = 1
children = []
for index in range(4):
    with (Path(sys.argv[2]) / f"child-{index}.json").open("w") as out:
        children.append(subprocess.Popen([sys.argv[1], "run", "web.typecheck", "--delta", "HEAD", "--json"], stdout=out))
statuses = [child.wait() for child in children]
if any(statuses) or not held[0]:
    raise SystemExit(1)
"#).unwrap();
    let bin = serde_json::to_string(env!("CARGO_BIN_EXE_fastgate")).unwrap();
    let receipts = serde_json::to_string(sample.home.path()).unwrap();
    // The resident allocation can make a child wait for memory. Leave room in
    // the deadline for all four verified completions under suite load.
    let outer = format!(
        "paths: [drive.py]\ncustom:\n  children:\n    type: test\n    limit: 60s\n    \
         run: [python3, drive.py, {bin}, {receipts}]\n"
    );
    sample.write(".fastgate/boundaries/outer.yaml", &outer);
    sample.machine("cpu=4 memory=4GiB");
    let args = ["run", "outer.children"];
    let (doc, out) = sample.json_env(&args, &[("FG_TEST_COLD_MEMORY_MIB", "4096")]);
    let children = (0..4)
        .map(|n| {
            fs::read_to_string(sample.home.path().join(format!("child-{n}.json")))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>();
    assert_eq!(code(&out), 0, "{doc}\n{children:?}");
    for result in children {
        let child: Value = serde_json::from_str(&result).expect("each caller reported");
        assert_eq!(units(&child), vec![WEB], "{child}");
        let bytes = child["admission"]["memory_bytes"]
            .as_u64()
            .expect("a verified child allocation");
        assert!(bytes > 0 && bytes <= 1 << 30, "{child}");
    }
}
