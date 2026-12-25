"""Synthetic samples for the benchmark trust checks."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

BENCH = Path(__file__).resolve().parents[1]
sys.dont_write_bytecode = True
sys.path.insert(0, str(BENCH))
from samples import CHECK


class Validation(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.sample = Path(self.temp.name) / "toy/unchanged/fastgate/01"
        (self.sample / "fastgate-run/run").mkdir(parents=True)
        (self.sample / "fastgate-run/run/t.log").touch()
        self.report = dict(schema_version=1, exit_code=0, ok=True, cases=dict(passed=1, failed=0, not_run=0, unjudged=0),
                           targets=[dict(name="t", status="passed", cache=dict(state="fresh"))])

    def flags(self, **metrics):
        (self.sample / "stdout.log").write_text(json.dumps(self.report, indent=2))
        (self.sample / "metrics.json").write_text(json.dumps(dict(exit=0, wall_s=1, **metrics)))
        return CHECK.check(self.sample, 8)["flags"]

    def test_default_debug_and_reported_profile(self):
        log = self.sample / "fastgate-run/run/t.log"
        log.write_text("Finished `test` profile [unoptimized] in 1s\n")
        self.assertEqual(self.flags(), [])
        self.report["targets"][0]["settings"] = {"build": {"profile": {"debug": 2}}}
        self.assertIn("PROFILE", self.flags())
        log.write_text("Finished `test` profile [unoptimized + debuginfo] in 1s\n")
        self.assertEqual(self.flags(), [])
        self.report["targets"][0]["settings"]["build"]["profile"]["debug"] = "project"
        self.assertEqual(self.flags(), [])

    def test_use_measured_capacity_for_a_cold_sample(self):
        self.sample = self.sample.parents[2] / "cold/fastgate/01"
        (self.sample / "fastgate-run/run").mkdir(parents=True)
        (self.sample / "fastgate-run/run/t.log").touch()
        self.report.update(width=4, effective_width=1.5)
        self.assertEqual(self.flags(cores=2), [])
        self.assertIn("NARROW", self.flags(cores=8))

    def test_zero_exit_does_not_hide_a_bad_report(self):
        self.assertEqual(self.flags(), [])
        self.report["targets"][0]["status"] = "failed"
        self.assertIn("REPORT", self.flags())
        self.report["targets"] = []
        self.assertIn("REPORT", self.flags())

    def test_a_flagged_or_timed_out_run_is_not_clean(self):
        self.assertTrue(self.flags(flags=["WIDTH"]))
        self.assertTrue(self.flags(timed_out=True))
        self.assertTrue(self.flags(warm_up_exit=1))

    def test_each_lane_needs_a_report(self):
        results = self.sample.parents[2]
        for cell, lanes in {"two-worktrees": 2, "four-worktrees": 4}.items():
            self.sample = results / cell / "fastgate/01"
            self.sample.mkdir(parents=True)
            for lane in range(1, lanes + 1):
                self.assertTrue({"REPORT", "NO-REPORT"} & set(self.flags()))
                (self.sample.parent / f"01.lanes-{lane}.log").write_text(json.dumps(self.report, indent=2))
            self.assertNotIn("REPORT", self.flags())

    def test_a_shadow_tool_runs_everything_in_each_cell(self):
        for cell in ("cold", "unchanged", "leaf-edit"):
            command = 'source "$1"; CELL=$2; fastgate_cache_flag fastgate-shadow'
            flag = subprocess.check_output(["bash", "-c", command, "_", BENCH / "projects/repos/_common.sh", cell],
                                           text=True)
            self.assertEqual(flag.strip(), "--cache-shadow")


if __name__ == "__main__":
    unittest.main()
