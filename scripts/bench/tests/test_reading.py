#!/usr/bin/env python3
"""What the bench scripts read and decide, without running anything.

Usage: python3 -I scripts/bench/tests/test_reading.py [-v]
"""

import json
from pathlib import Path
import sys
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import broken  # noqa: E402
import compare  # noqa: E402
import counts  # noqa: E402


class Counts(unittest.TestCase):
    def check(self, text, passed, skipped, failed, reader):
        self.assertEqual(counts.cases(text), dict(passed=passed, skipped=skipped, failed=failed, reader=reader))

    def test_each_tool_s_closing_lines(self):
        self.check("==== 2 failed, 7312 passed, 12 skipped, 3 xfailed in 61.20s (0:01:01) ====\n", 7312, 15, 2, "pytest")
        self.check("\nResults (80.12s):\n      7312 passed\n        12 skipped\n", 7312, 12, 0, "pytest")
        self.check("\x1b[2m Test Files \x1b[22m 80 passed (80)\n\x1b[2m      Tests \x1b[22m \x1b[32m1336 passed\x1b[39m | 6 skipped (1342)\n",
                   1336, 6, 0, "vitest")
        self.check("Test Suites: 102 passed, 102 total\nTests:       1 skipped, 1021 passed, 1022 total\n", 1021, 1, 0, "jest")
        self.check(" 1501 pass\n 2 skip\n 0 fail\n 4012 expect() calls\nRan 1503 tests across 88 files. [9.1s]\n", 1501, 2, 0, "bun")
        self.check("     Summary [ 182.744s] 9990 tests run: 9990 passed, 45 skipped\n", 9990, 45, 0, "nextest")
        self.check("  1/3 Test  #1: aes ......   Passed    0.10 sec\n  2/3 Test  #2: des ...***Skipped   0.00 sec\n"
                   "  3/3 Test  #3: rsa ...***Failed   0.00 sec\n67% tests passed, 1 tests failed out of 3\n", 1, 1, 1, "ctest")
        self.check("Test run summary: Passed!\n  total: 12\n  failed: 0\n  succeeded: 11\n  skipped: 1\n", 11, 1, 0, "dotnet")

    def test_go_counts_top_level_tests_only(self):
        events = [("p", "TestA", "pass"), ("p", "TestA/sub", "pass"), ("q", "TestA", "pass"), ("q", "TestB", "skip")]
        self.check("".join(json.dumps({"Time": "t", "Action": a, "Package": p, "Test": t}) + "\n" for p, t, a in events),
                   2, 1, 0, "go_json")

    def test_an_unknown_output_is_no_count(self):
        self.assertIsNone(counts.cases("all good\n"))


def report(*failed, more=0):
    """A report in which these cases failed, and `more` that it does not name."""
    return {"failures": [{"target": "t", "case": case, "same_cause": []} for case in failed],
            "targets": [{"name": "t", "status": "failed" if failed else "passed", "cases": {"failed": len(failed) + more}}]}


class Verdicts(unittest.TestCase):
    def state(self, user, user_exit, fresh, fresh_exit, case=""):
        return broken.judge(user, user_exit, fresh, fresh_exit, case)["state"]

    def test_only_equal_failures_are_ok(self):
        self.assertEqual(self.state(report("a", "b"), 1, report("a", "b"), 1, "a"), "ok")
        self.assertEqual(self.state(report(), 0, report("a"), 1), "WRONG PASS")
        self.assertEqual(self.state(report("a"), 1, report("a", "b"), 1), "WRONG PASS")
        self.assertEqual(self.state(report("a", "b"), 1, report("a"), 1), "differs")
        self.assertEqual(self.state(None, 70, report("a"), 1), "differs")

    def test_a_break_that_broke_nothing_or_something_else_is_void(self):
        self.assertEqual(self.state(report(), 0, report(), 0), "void")
        self.assertEqual(self.state(report("a"), 1, report("a"), 1, "other"), "void")
        self.assertEqual(self.state(report(), 0, None, 3), "WRONG PASS")

    def test_cases_that_the_report_leaves_out_are_compared_by_number(self):
        self.assertEqual(self.state(report("a", more=30), 1, report("b", more=30), 1), "ok")
        self.assertEqual(self.state(report("a", more=29), 1, report("b", more=30), 1), "WRONG PASS")


def rows(*walls):
    return [{"wall_s": wall} for wall in walls]


class Compare(unittest.TestCase):
    def test_slower_means_slower_than_the_slowest_own_sample(self):
        self.assertEqual(compare.verdict(rows(10, 11, 12), rows(12.1, 12.2, 13)), ("0.90x", "SLOWER"))
        self.assertEqual(compare.verdict(rows(10, 11, 12), rows(11.5)), ("0.96x", "same"))
        self.assertEqual(compare.verdict(rows(10, 11, 12), rows(1)), ("11.00x", "faster"))
        self.assertEqual(compare.verdict(rows(10), rows(5))[1], "faster (1 own sample)")
        self.assertEqual(compare.verdict([], rows(5)), ("-", "no own sample"))


if __name__ == "__main__":
    unittest.main()
