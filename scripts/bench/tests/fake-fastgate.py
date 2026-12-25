#!/usr/bin/env python3
"""Stands in for the fastgate program in the harness's tests: one target with one case per file in data/.

A case fails when its file holds the word "broken". A pass is kept in FASTGATE_HOME under the file's
content, as a careful tool does. A file `version` beside the program names the version it says it is.
The lab's fake.json makes it misbehave:
  "blind": ["data/child"]   reuse the pass of this file whatever it holds now, which is the wrong pass to catch
  "hang": true              start a helper in a unit of its own, as fastgate does, then wait for ever
  "drop": "data/a"          do not run this case and do not say so
"""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

if sys.argv[1:3] == ["config", "show"]:
    sys.exit(0)
if "--version" in sys.argv:
    said = Path(__file__).with_name("version")
    print("fastgate", said.read_text().strip() if said.exists() else "0.0.0-fake")
    sys.exit(0)
home = Path(os.environ["FASTGATE_HOME"])
lab = home.parents[3]
mode = json.loads((lab / "fake.json").read_text()) if (lab / "fake.json").exists() else {}
with (lab / "calls.log").open("a") as out:
    out.write(" ".join(sys.argv[1:]) + "\n")
# fastgate keys every variable it does not know, so the harness's tests read what reached it.
with (lab / "seen.log").open("a") as out:
    out.write(" ".join(sorted(name for name in os.environ if name.startswith(("FG_", "BENCH_")))) + "\n")
if mode.get("hang"):
    print("a line before it hangs", flush=True)
    subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", f"--slice=app-fastgate_{lab.name.split('.')[-1]}.slice",
                      "sleep", "600"])
    time.sleep(600)

fresh, passes = "--no-cache" in sys.argv, home / "passes.json"
known = json.loads(passes.read_text()) if passes.exists() else {}
ran, kept, failed = [], [], []
for file in sorted(str(path) for path in Path("data").iterdir()):
    if file == mode.get("drop"):
        continue
    key = "blind" if file in mode.get("blind", []) else hashlib.sha256(Path(file).read_bytes()).hexdigest()
    if not fresh and known.get(file) == key:
        kept.append(file)
        continue
    ran.append(file)
    if "broken" in Path(file).read_text():
        failed.append(file)
    else:
        known[file] = key
if not fresh:
    pending = home / f"passes-{os.getpid()}.tmp"
    pending.write_text(json.dumps(known))
    pending.replace(passes)
whole = kept and not ran
target = {"name": "all", "status": "failed" if failed else "passed",
          "cases": {"passed": len(kept) if whole else len(ran) - len(failed), "failed": len(failed)},
          "cache": {"state": "reused" if whole else "fresh"}, "reused": {"passed": len(kept)} if whole else None,
          "narrowed": {"noun": "file", "ran": len(ran), "kept": len(kept), "kept_cases": len(kept)} if kept and ran else None}
cases = {"passed": target["cases"]["passed"], "failed": len(failed), "skipped": 0, "not_run": 0, "unjudged": 0}
run_dir = home / f"run-{os.getpid()}"
run_dir.mkdir(parents=True)
(run_dir / "all.log").write_text("\n".join(ran))
print(json.dumps({"schema_version": 1, "run_dir": str(run_dir), "ok": not failed, "exit_code": int(bool(failed)), "cases": cases, "targets": [target], "width": 4, "effective_width": 6.0,
                  "phases": {"build_ms": 1000, "test_ms": 2000, "lock_wait_ms": 0},
                  "failures": [{"target": "all", "case": file, "same_cause": []} for file in failed]}, indent=2))
sys.exit(1 if failed else 0)
