#!/usr/bin/env python3
"""The whole harness against a toy project and a fake fastgate: no build, no network, under two minutes.

Usage: python3 -I scripts/bench/tests/test_harness.py [-v] [Class.test_name]...
It needs a user systemd, as the harness does. Every test gets a lab of its own in /var/tmp, and the lab's
processes are ended after it.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parent
os.environ["FG_LAB"] = "/nonexistent-lab"       # the modules below read it once; only their pure parts run here
sys.path.insert(0, str(SCRIPTS))
import sweep  # noqa: E402

CONFIG = "# toy\n"


def until(condition, seconds, what):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if found := condition():
            return found
        time.sleep(0.1)
    raise AssertionError(f"not within {seconds} s: {what}")


class Lab(unittest.TestCase):
    """A lab folder with the toy project, its adapter and the fake program."""

    def setUp(self):
        self.lab = Path(tempfile.mkdtemp(prefix="fastgate-bench-test.", dir="/var/tmp"))
        self.addCleanup(shutil.rmtree, self.lab, ignore_errors=True)
        # An empty slice outlives its processes, so the fake's is stopped by name, after the sweep.
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"app-fastgate_{self.lab.name.split('.')[-1]}.slice"],
                        capture_output=True, check=False)
        self.addCleanup(sweep.end, self.lab, grace=1)
        source, private = self.lab / "src/toy", self.lab / "bench/private"
        for folder in (source / "data", private / "repos", private / "configs", self.lab / "bin"):
            folder.mkdir(parents=True)
        for name in ("a", "b", "child"):
            (source / "data" / name).write_text("fine\n")
        (source / "README.md").write_text("# toy\n")
        (source / ".gitignore").write_text("data/dist\n")
        for words in (["init", "-q"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@example.invalid",
                                                    "commit", "-q", "--no-verify", "-m", "toy"]):
            subprocess.run(["git", "-C", str(source), *words], check=True)
        shutil.copyfile(HERE / "toy.sh", private / "repos/toy.sh")
        shutil.copy(HERE / "fake-fastgate.py", self.lab / "bin/fastgate")
        self.config = private / "configs/toy/fastgate.toml"
        boundaries = self.config.parent / ".fastgate/boundaries"
        boundaries.mkdir(parents=True)
        (boundaries / "data.toml").write_text('paths = ["data/**"]\n[target.all]\nrunner = "command"\ncommand = ["true"]\n')
        self.config.write_text(CONFIG)
        new = self.config.parent / ".fastgate"
        (new / "fastgate.yaml").write_text("id: toy\n")
        (new / "boundaries/data.yaml").write_text('paths: ["data/**"]\ncustom:\n  all: { type: test, run: ["true"] }\n')
        self.env = {**os.environ, "FG_LAB": str(self.lab), "FG_RESULTS": str(self.lab / "results"), "FG_REFERENCE": "0",
                    "BENCH_PRIVATE_DIR": str(private), "FG_INSTANCE": "test", "PYTHONDONTWRITEBYTECODE": "1",
                    "PATH": f"{self.lab}/bin:{os.environ['PATH']}"}

    def install(self, version):
        """The fake says from now on that it is this version."""
        (self.lab / "bin/version").write_text(version)

    def misbehave(self, **how):
        (self.lab / "fake.json").write_text(json.dumps(how))

    def plan(self, scenarios, **more):
        path = self.lab / "plan.json"
        path.write_text(json.dumps([{"repo": "toy", "as_user": True, "scenarios": scenarios,
                                     "samples": dict.fromkeys(scenarios, 1), **more}]))
        return path

    def run_plan(self, scenarios, **more):
        done = subprocess.run([sys.executable, str(SCRIPTS / "runner.py"), str(self.plan(scenarios, **more))],
                              env=self.env, text=True, capture_output=True, check=False)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertNotIn('"scenario-failed"', done.stdout)
        self.assertNotIn('"setup-failed"', done.stdout)
        return self.events()

    def events(self):
        path = self.lab / "results/progress.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def metrics(self, cell, tool="fastgate", sample="01"):
        return json.loads((self.lab / "results/toy" / cell / tool / sample / "metrics.json").read_text())

    def summarise(self, *more):
        done = subprocess.run([sys.executable, "-I", str(SCRIPTS / "summarise.py"), "--results", str(self.lab / "results"),
                               "--plan", str(self.lab / "plan.json"), *more],
                              env=self.env, text=True, capture_output=True, check=False)
        self.assertNotIn("Traceback", done.stderr)
        return done.returncode, done.stdout

    def calls(self):
        return (self.lab / "calls.log").read_text().splitlines()


class Cells(Lab):
    def test_a_whole_plan_gives_one_table_per_language_and_every_number(self):
        self.run_plan(["cold", "unchanged", "leaf-edit", "shared-edit", "fresh-worktree", "four-worktrees",
                       "two-worktrees"])
        code, text = self.summarise()
        self.assertEqual(code, 0, text)
        self.assertIn("## Toy", text)
        self.assertIn("### toy: `own` against `fastgate`", text)
        self.assertIn("1 of 1 targets", text)                      # unchanged: the whole target was reused
        self.assertIn("3 pieces kept, 1 ran", text)                # leaf-edit
        row = self.metrics("cold")
        for key in ("wall_s", "bytes_written", "disk_kept_bytes", "config_sha256", "language", "own_tool", "limit_s"):
            self.assertIsNotNone(row[key], key)
        self.assertEqual(self.metrics("cold", "own")["own_cases"]["passed"], 4)
        self.assertEqual(row["left_running"], {})
        for cell, lanes in {"two-worktrees": 2, "four-worktrees": 4}.items():
            folder = self.lab / "results/toy" / cell / "fastgate"
            self.assertEqual(len(list(folder.glob("01.lanes-*.log"))), lanes)
            self.assertEqual([line.split()[1] for line in (folder / "01.lanes").read_text().splitlines()], ["0"] * lanes)

    def test_the_cold_run_of_a_user_saves_its_passes_and_the_truth_run_reads_none(self):
        self.run_plan(["cold", "broken-edit"], tools=["fastgate"])
        calls = self.calls()
        self.assertEqual(calls[0], "run --json --no-fail-fast --cache")
        self.assertIn("run --json --no-fail-fast --cache --changed HEAD", calls)
        self.assertIn("run --json --no-fail-fast --no-cache", calls)

    def test_edits_change_code_and_are_put_back(self):
        self.run_plan(["leaf-edit"])
        self.assertEqual((self.lab / "tools/toy/fastgate/data/a").read_text(), "fine\n")
        self.assertEqual(list((self.lab / "bench/edits").iterdir()), [])

    def test_a_plan_that_adds_samples_gives_them_the_next_numbers(self):
        self.run_plan(["leaf-edit"], tools=["fastgate"])
        self.run_plan(["leaf-edit"], tools=["fastgate"], samples={"leaf-edit": 2}, samples_from=2)
        self.assertEqual([event["sample"] for event in self.events() if event["event"] == "sample"], [1, 2, 3])
        self.assertEqual(self.metrics("leaf-edit", sample="03")["exit"], 0)

    def test_a_docs_edit_appends_to_the_page_and_puts_it_back(self):
        events = self.run_plan(["docs-edit"])
        self.assertTrue(any(event.get("scenario") == "docs-edit" and event.get("event") == "sample" for event in events),
                        events)
        self.assertEqual((self.lab / "tools/toy/fastgate/README.md").read_text(), "# toy\n")
        self.assertEqual(list((self.lab / "bench/edits").iterdir()), [])

    def test_an_adapter_without_breaks_still_runs(self):
        adapter = self.lab / "bench/private/repos/toy.sh"
        adapter.write_text("".join(line for line in adapter.read_text().splitlines(True) if not line.startswith("BREAK")))
        self.run_plan(["unchanged"])
        self.assertEqual(self.summarise()[0], 0)
        refused = subprocess.run([sys.executable, str(SCRIPTS / "runner.py"), str(self.plan(["broken-edit"])), "--check"],
                                 env=self.env, text=True, capture_output=True, check=False)
        self.assertEqual(refused.returncode, 2)
        self.assertIn("names no BREAKS", refused.stderr)

    def test_fewer_cases_than_the_own_command_fail_the_run(self):
        self.misbehave(drop="data/b")
        self.run_plan(["cold"])
        code, text = self.summarise()
        self.assertEqual(code, 1)
        self.assertIn("toy/cold/fastgate/01: 3 cases passed, and the own command passed 4", text)

    def test_an_earlier_run_gives_the_own_command_only_on_the_same_machine(self):
        self.run_plan(["cold"], tools=["own"])
        self.summarise()
        shutil.move(self.lab / "summary.json", self.lab / "own.json")
        self.run_plan(["cold"], tools=["fastgate"])
        code, text = self.summarise("--own-from", str(self.lab / "own.json"))
        self.assertEqual(code, 0, text)
        self.assertIn("(1 own sample)", text)
        rows = [{**row, "instance": "another"} for row in json.loads((self.lab / "own.json").read_text())]
        (self.lab / "own.json").write_text(json.dumps(rows))
        self.assertEqual(self.summarise("--own-from", str(self.lab / "own.json"))[0], 2)

    def test_a_count_that_nothing_checks_fails_the_run(self):
        self.run_plan(["cold"], tools=["fastgate"])
        code, text = self.summarise()
        self.assertEqual(code, 1)
        self.assertIn("nothing to compare them with", text)

    def test_the_measured_tool_sees_none_of_the_harness_s_own_variables(self):
        self.run_plan(["unchanged", "four-worktrees"], tools=["fastgate"])
        self.assertTrue((self.lab / "results/toy/unchanged").is_dir(), "the driver keeps its own results folder")
        seen = set((self.lab / "seen.log").read_text().split())
        self.assertEqual(seen, {"BENCH_REPO", "BENCH_TOOL", "FG_LAB"})


class SampleEnv(unittest.TestCase):
    """fastgate keys every variable it does not know, so a harness variable such as the results folder
    would make a pass that one plan stored miss in the next."""

    def test_only_the_names_an_adapter_or_tool_reads_reach_a_sample(self):
        import adapter
        harness = dict.fromkeys(["FG_RESULTS", "FG_INSTANCE", "FG_REFERENCE", "FG_NO_FETCH", "FG_UNIT", "FG_INPUTS",
                                 "FG_BUSY", "FG_SOME_LATER_NAME", "BENCH_PRIVATE_DIR"], "x")
        read = {"FG_LAB": "/lab", "FG_RAM_BUDGET": "14GiB", "FG_GRADLE_BUILD_CACHE": "/cache", "CARGO_HOME": "/cargo"}
        with mock.patch.dict(os.environ, {**harness, **read}):
            env = adapter.sample_env("toy", "fastgate")
        self.assertEqual(sorted(set(harness) & set(env)), [])
        self.assertEqual({name: env.get(name) for name in read}, read)
        self.assertEqual((env["BENCH_REPO"], env["BENCH_TOOL"], env["LC_ALL"]), ("toy", "fastgate", "C"))


class Plans(unittest.TestCase):
    def test_every_plan_of_this_repo_names_only_what_exists(self):
        for plan in sorted((SCRIPTS / "plans").glob("*.json")):
            # The long configs of the older series have the old form alone.
            for version in ("0.8.1",) if plan.stem == "public" else ("0.8.1", "0.9.0"):
                done = self.check(plan, version)
                self.assertEqual(done.returncode, 0, f"{plan.name} with {version}: {done.stderr}")

    def check(self, plan, version):
        with tempfile.TemporaryDirectory() as program:
            shutil.copy(HERE / "fake-fastgate.py", f"{program}/fastgate")
            Path(program, "version").write_text(version)
            env = {key: value for key, value in os.environ.items() if key != "BENCH_PRIVATE_DIR"}
            return subprocess.run([sys.executable, str(SCRIPTS / "runner.py"), str(plan), "--check"], text=True,
                                  env={**env, "PATH": f"{program}:{env['PATH']}"}, capture_output=True, check=False)

    def test_a_config_without_the_form_of_this_fastgate_stops_the_plan(self):
        done = self.check(SCRIPTS / "plans/public.json", "0.9.0")
        self.assertEqual(done.returncode, 2)
        self.assertIn("ruff-long: missing config directory or historical design: no .fastgate/fastgate.yaml", done.stderr)


class BrokenEdit(Lab):
    def test_a_tool_that_sees_every_break_is_ok(self):
        self.run_plan(["broken-edit"], tools=["fastgate"])
        code, text = self.summarise()
        self.assertEqual(code, 0, text)
        self.assertIn("Shapes proved here: child, dist.", text)
        self.assertEqual((self.lab / "tools/toy/fastgate/data/dist").read_text(), "fine\n")

    def test_a_tool_that_reuses_wrongly_is_caught(self):
        self.misbehave(blind=["data/child"])
        events = self.run_plan(["broken-edit"], tools=["fastgate"])
        states = {(event["name"], event["role"]): event["state"] for event in events if event["event"] == "broken-edit"}
        self.assertEqual(states[("child-data", "broken-edit")], "WRONG PASS")
        self.assertEqual(states[("child-data", "broken-plain")], "WRONG PASS")
        self.assertEqual(states[("dist-built", "broken-plain")], "ok")
        code, text = self.summarise()
        self.assertEqual(code, 1)
        self.assertIn("- WRONG PASS: toy/fastgate, child-data", text)
        self.assertIn("data/child", text)


class Config(Lab):
    def test_renaming_a_boundary_retires_old_files_in_a_warm_checkout(self):
        folder = self.config.parent / ".fastgate"
        (self.config.parent / ".fastignore").write_text("scratch\n")
        (folder / "reads.toml").write_text("# old\n")
        self.run_plan(["cold"], tools=["fastgate"])
        ignore = self.lab / "tools/toy/fastgate/.fastignore"
        self.assertEqual(ignore.read_text(), "scratch\n")
        (self.config.parent / ".fastignore").unlink()
        (folder / "reads.toml").unlink()
        (folder / "boundaries/data.toml").rename(folder / "boundaries/new.toml")
        self.run_plan(["unchanged"], tools=["fastgate"])
        checkout = self.lab / "tools/toy/fastgate"
        self.assertFalse(ignore.exists())
        self.assertEqual(sorted(p.name for p in (checkout / ".fastgate").rglob("*") if p.is_file()), ["new.toml"])
        self.assertFalse(subprocess.check_output(["git", "-C", checkout, "status", "--porcelain", "--", ".fastgate"]))
        # A checkout installed before file inventories were added has only the original receipt.
        receipt = subprocess.check_output(["git", "-C", checkout, "rev-parse", "--path-format=absolute",
                                           "--git-path", "fastgate-bench-config"], text=True).strip()
        Path(receipt + ".files").unlink()
        (folder / "boundaries/new.toml").rename(folder / "boundaries/data.toml")
        self.run_plan(["unchanged"], tools=["fastgate"])
        self.assertFalse((checkout / ".fastgate/boundaries/new.toml").exists())

    def test_another_version_in_the_same_lab_gets_its_own_form_and_nothing_of_the_other(self):
        (self.config.parent / ".fastignore").write_text("old\n")
        (self.config.parent / ".fastignore-0.9").write_text("new\n")
        checkout, home = self.lab / "tools/toy/fastgate", self.lab / "home/toy/fastgate/fastgate"
        forms = {"0.8.1": ("toml", "old\n", ["boundaries/data.toml"]),
                 "0.9.0": ("yaml", "new\n", ["boundaries/data.yaml", "fastgate.yaml"])}
        for version in ("0.8.1", "0.9.0", "0.8.1"):
            form, ignore, files = forms[version]
            self.install(version)
            self.run_plan(["cold"], tools=["fastgate"])
            self.assertEqual(self.metrics("cold")["config_form"], form)
            self.assertEqual((checkout / "fastgate.toml").exists(), form == "toml", version)
            self.assertEqual((checkout / ".fastignore").read_text(), ignore)
            folder = checkout / ".fastgate"
            self.assertEqual(sorted(str(p.relative_to(folder)) for p in folder.rglob("*") if p.is_file()), files)
            self.assertEqual([p.name for p in home.glob("fastgate.*")], [f"fastgate.{form}"])
            self.assertFalse(subprocess.check_output(["git", "-C", checkout, "status", "--porcelain"]))

    def test_a_changed_config_is_installed_again_and_its_hash_recorded(self):
        self.run_plan(["cold"], tools=["fastgate"])
        before = self.metrics("cold")
        self.config.write_text(CONFIG + "# changed\n")
        events = self.run_plan(["cold"], tools=["fastgate"])
        after = self.metrics("cold")
        self.assertNotEqual(before["config_sha256"], after["config_sha256"])
        self.assertEqual((self.lab / "tools/toy/fastgate/fastgate.toml").read_text(), CONFIG + "# changed\n")
        self.assertEqual(events[-1]["event"], "done")

    def test_a_config_that_changes_while_the_plan_runs_reaches_the_next_sample(self):
        self.run_plan(["cold"], tools=["fastgate"])
        checkout = self.lab / "tools/toy/fastgate"
        self.config.write_text(CONFIG + "# later\n")
        program = ("import sys; sys.path.insert(0, sys.argv[1]); import adapter; "
                   "print(adapter.config_state('toy', 'fastgate', sys.argv[2])['config_reinstalled'])")
        said = [subprocess.run([sys.executable, "-c", program, str(SCRIPTS), str(checkout)], env=self.env, text=True,
                               capture_output=True, check=True).stdout.strip() for _ in range(2)]
        self.assertEqual(said, ["True", "False"])
        self.assertTrue((checkout / "fastgate.toml").read_text().endswith("# later\n"))


class Limits(Lab):
    def test_a_sample_over_its_limit_ends_with_what_it_started_and_keeps_its_output(self):
        self.misbehave(hang=True)
        events = self.run_plan(["cold"], tools=["fastgate"], limit_s={"cold": 3})
        row = self.metrics("cold")
        self.assertEqual((row["exit"], row["timed_out"]), (124, "over its limit of 3 s"))
        self.assertLess(row["wall_s"], 30)
        self.assertIn("a line before it hangs", (self.lab / "results/toy/cold/fastgate/01/stdout.log").read_text())
        self.assertEqual(sweep.find(self.lab), {})                 # the helper in its own slice included
        self.assertEqual([event["exit"] for event in events if event["event"] == "sample"], [124])
        code, text = self.summarise()
        self.assertEqual(code, 1)
        self.assertIn("over its limit of 3 s", text)

    def test_two_failures_in_a_row_drop_the_tool_and_the_others_go_on(self):
        self.misbehave(hang=True)
        events = self.run_plan(["cold"], limit_s={"cold": 1}, samples={"cold": 4})
        samples = [event["tool"] for event in events if event["event"] == "sample"]
        self.assertEqual((samples.count("fastgate"), samples.count("own")), (2, 4))
        self.assertIn("tool-dropped", [event["event"] for event in events])


class Stop(Lab):
    """lab.sh as the server has it, with a unit of the test's own."""

    def setUp(self):
        super().setUp()
        shutil.copytree(SCRIPTS, self.lab / "bench/scripts", ignore=shutil.ignore_patterns("tests", "__pycache__"))
        (self.lab / "bench/runs").mkdir()
        (self.lab / "bench/build.txt").write_text("fake\n")
        (self.lab / "instance").write_text("test\n")
        self.unit = f"fastgate-bench-test-{os.getpid()}"
        self.env.update(FG_UNIT=self.unit, FG_INPUTS=str(self.lab), FG_BUSY="no-such-program")
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", self.unit], capture_output=True, check=False)

    def lab_sh(self, *words):
        return subprocess.run(["bash", str(SCRIPTS / "lab.sh"), *words], env=self.env, text=True, capture_output=True, check=False)

    def hang(self):
        self.misbehave(hang=True)
        self.plan(["leaf-edit"], tools=["fastgate"])
        started = self.lab_sh("start", "one")
        self.assertEqual(started.returncode, 0, started.stderr)
        until(lambda: len(sweep.find(self.lab)) >= 2, 40, "the sample and its helper run")
        return self.lab_sh("idle")

    def test_stop_ends_the_plan_the_sample_and_its_helpers(self):
        self.assertIn("is running", self.hang().stderr)
        stopped = self.lab_sh("stop")
        self.assertEqual(stopped.returncode, 0, stopped.stdout + stopped.stderr)
        self.assertEqual(sweep.find(self.lab), {})
        self.assertEqual(self.lab_sh("idle").returncode, 0)
        self.assertTrue(self.lab_sh("state").stdout.startswith("stopped one"))
        self.assertEqual(self.lab_sh("stop").returncode, 0)        # nothing to stop is no error

    def test_a_bare_systemctl_stop_ends_them_too(self):
        self.hang()
        subprocess.run(["systemctl", "--user", "stop", self.unit], check=True)
        self.assertEqual(sweep.find(self.lab), {})

    def test_stop_ends_what_an_earlier_plan_left_after_its_unit_is_gone(self):
        folder = self.lab / "tools/toy"
        folder.mkdir(parents=True)
        left = subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", "sleep", "600"], cwd=folder)
        until(lambda: sweep.find(self.lab), 10, "the left process is seen")
        self.assertIn("processes of an earlier run", self.lab_sh("idle").stderr)
        self.assertEqual(self.lab_sh("stop").returncode, 0)
        left.wait(5)
        self.assertEqual(self.lab_sh("idle").returncode, 0)

    def test_a_plan_with_an_unknown_tool_does_not_start(self):
        self.plan(["cold"], tools=["own", "ghost"])
        refused = self.lab_sh("start", "two")
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("the adapter names no tool ghost", refused.stderr)
        self.assertFalse((self.lab / "bench/runs/two").exists())

    def test_a_script_keeps_its_work_folder_and_ends_with_everything_it_started(self):
        script = self.lab / "bench/private/job.py"
        script.write_text("import os, sys, time\nopen(sys.argv[1] + '/seen', 'a').write(' '.join(sys.argv[2:]) + chr(10))\n"
                          "if not os.path.exists(sys.argv[1] + '/go-on'): time.sleep(600)\n")
        run = self.lab / "bench/runs/script-job-1"
        self.assertNotEqual(self.lab_sh("script", "job-1", "none.py").returncode, 0)
        started = self.lab_sh("script", "job-1", "job.py", "fresh", "a b $HOME")
        self.assertEqual(started.returncode, 0, started.stderr)
        until((run / "work/seen").exists, 20, "the script runs")
        self.assertTrue(self.lab_sh("state").stdout.startswith("running script-job-1"))
        self.assertNotEqual(self.lab_sh("script", "job-2", "job.py").returncode, 0)
        self.assertEqual(self.lab_sh("stop").returncode, 0)
        self.assertEqual(sweep.find(self.lab), {})
        self.assertTrue(self.lab_sh("state").stdout.startswith("stopped script-job-1"))
        (run / "work/go-on").write_text("")
        self.assertEqual(self.lab_sh("script", "job-1", "job.py", "fresh", "a b $HOME").returncode, 0)
        until(lambda: self.lab_sh("state").stdout.startswith("done script-job-1"), 20, "the script ends")
        self.assertEqual((run / "work/seen").read_text(), "fresh a b $HOME\n" * 2)

    def test_a_failed_script_is_not_done(self):
        (self.lab / "bench/private/bad.py").write_text("raise SystemExit(3)\n")
        self.assertEqual(self.lab_sh("script", "bad", "bad.py").returncode, 0)
        until(lambda: not self.lab_sh("state").stdout.startswith("running"), 20, "the script ends")
        self.assertTrue(self.lab_sh("state").stdout.startswith("stopped script-bad"))

    def test_push_takes_a_program_that_another_server_built_only_whole_and_of_the_same_commit(self):
        home = self.lab / "home"
        self.env["HOME"] = str(home)
        (home / ".local/bin").mkdir(parents=True)
        source, inputs = self.lab / "fastgate-source/fastgate", self.lab / "inputs"
        source.mkdir(parents=True)
        inputs.mkdir()
        for name in ("VERSION", "Cargo.lock"):
            (source / name).write_text("1\n")
        subprocess.run(["tar", "--zstd", "-cf", inputs / "fastgate.tar.zst", "-C", source.parent, "fastgate"], check=True)
        subprocess.run(["tar", "--zstd", "-cf", inputs / "bench.tar.zst", "-C", self.lab / "bench", "scripts", "private"], check=True)
        program = inputs / "fastgate"
        program.write_text("#!/bin/sh\necho fastgate 1\n")
        digest = subprocess.run(["sha256sum", program], text=True, capture_output=True, check=True).stdout.split()[0]
        (inputs / "build.txt").write_text(f"1-abc\nfastgate 1\n{digest}  /elsewhere/fastgate\n")
        self.env["FG_INPUTS"] = str(inputs)
        pushed = self.lab_sh("push", "1-abc", "built")
        self.assertEqual(pushed.returncode, 0, pushed.stderr)
        self.assertIn(digest, (self.lab / "bench/build.txt").read_text())
        self.assertNotEqual(self.lab_sh("push", "1-def", "built").returncode, 0)
        program.write_text("#!/bin/sh\necho fastgate 1 # cut\n")
        broken = self.lab_sh("push", "1-abc", "built")
        self.assertIn("did not arrive whole", broken.stderr)
        self.assertFalse((self.lab / "bench/build.txt").exists())      # so no plan starts


if __name__ == "__main__":
    unittest.main()
