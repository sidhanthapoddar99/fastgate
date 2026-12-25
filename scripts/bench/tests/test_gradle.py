"""Run the benchmark adapter with disposable tool homes and a fake wrapper."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest

PROJECTS = Path(__file__).resolve().parents[1] / "projects"


class Gradle(unittest.TestCase):
    # Each command names the config's form, as the harness does, so that no test needs a fastgate on PATH.
    def test_home_belongs_to_the_tool(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tool = root / "cache/gradle"
            tool.mkdir(parents=True)
            command = r"""
set -euo pipefail
CONFIG_FORM=toml
mise() { if [[ $1 == where ]]; then echo /fixture/java; fi; }
source "$1/repos/junit5.sh"
tool_env gradle "$2"
printf '%s\n' "$HOME" "${GRADLE_USER_HOME-}"
"""
            text = subprocess.check_output(["bash", "-c", command, "_", PROJECTS, tool],
                                           env=dict(os.environ, HOME=str(root)), text=True)
            for home in text.splitlines():
                self.assertTrue(Path(home).is_relative_to(tool), home)

    def test_warm_up_preserves_the_mise_installation(self):
        with tempfile.TemporaryDirectory() as tmp:
            command = r"""
set -euo pipefail
CONFIG_FORM=toml
original=$HOME
mise() {
    [[ $HOME == "$original" ]] || return 99
    if [[ $1 == where ]]; then echo "$HOME/java"; fi
}
source "$1/repos/junit5.sh"
tool_env fastgate "$2"
first=$JAVA_HOME
tool_env fastgate "$2"
[[ $JAVA_HOME == "$first" && $HOME == "$2/home" ]]
"""
            subprocess.run(["bash", "-c", command, "_", PROJECTS, Path(tmp) / "cache"],
                           env=dict(os.environ, HOME=tmp), check=True)

    def test_warm_checkout_updates_the_previous_extra_file_list(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", root], check=True)
            probe = r"""
from pathlib import Path
import adapter, forms, sys
forms.current = lambda: "toml"
root = Path(sys.argv[1])
(root / ".git/fastgate-bench-config").write_text("junit5\n")
assert adapter.config_state("junit5", "fastgate", root)["config_reinstalled"]
assert not adapter.config_state("junit5", "fastgate", root)["config_reinstalled"]
"""
            subprocess.run([sys.executable, "-B", "-c", probe, root], cwd=PROJECTS.parent,
                           env=dict(os.environ, BENCH_PRIVATE_DIR=""), check=True)
            for name in ("bench.init.gradle.kts", "junit-merge.py"):
                self.assertEqual((root / name).read_bytes(), (PROJECTS / "configs/files" / name).read_bytes())

    def test_lock_held_during_the_task_and_merge_and_failures_propagate(self):
        config = PROJECTS / "configs/junit5/.fastgate/boundaries/examples.toml"
        command = tomllib.loads(config.read_text())["target"]["documentation"]["command"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wrapper = root / "gradlew"
            wrapper.write_text("""#!/bin/bash
if flock -n ./gradlew true; then exit 80; fi
test ! -f documentation/build/test-results/test/stale.xml || exit 81
exit "$TASK_EXIT"
""")
            wrapper.chmod(0o700)
            (root / "junit-merge.py").write_text("""import os, subprocess
if not subprocess.call(["flock", "-n", "./gradlew", "true"]):
    raise SystemExit(82)
raise SystemExit(int(os.environ["MERGE_EXIT"]))
""")
            for task, merge in [(0, 0), (9, 0), (0, 3)]:
                old = root / "documentation/build/test-results/test/stale.xml"
                old.parent.mkdir(parents=True)
                old.touch()
                env = dict(os.environ, TASK_EXIT=str(task), MERGE_EXIT=str(merge), FASTGATE_JUNIT="out.xml")
                run = subprocess.run(command, cwd=root, env=env, timeout=10)
                self.assertEqual(run.returncode, task or merge)

    def test_the_workspace_lock_covers_a_fresh_report(self):
        folder = PROJECTS / "configs/junit5/.fastgate/boundaries"
        targets = [t for p in folder.glob("*.toml") for t in tomllib.loads(p.read_text()).get("target", {}).values()]
        self.assertEqual(len(targets), 4)
        for target in targets:
            self.assertNotIn("threads", target)
            argv = target["command"]
            self.assertEqual(argv[:2], ["flock", "./gradlew"])
            self.assertNotIn("getent", argv[-1])
            self.assertNotIn("fastgate-lab", argv[-1])
            self.assertIn("junit-merge.py", argv[-1])


if __name__ == "__main__":
    unittest.main()
