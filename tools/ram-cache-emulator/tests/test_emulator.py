import io
import json
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import emulator
from days import calendar, day
from measured import cases, check
from model import Cache, profiles
from rules import RULES


class Measurements(unittest.TestCase):
    def test_all_observed_totals_and_clear_orders(self):
        rows = list(check(cases()))
        self.assertEqual(len(rows), 48)
        self.assertEqual([r for r in rows if not r["ok"]], [])
        self.assertEqual(sum(r["order"] == "pass" for r in rows), 16)

    def test_absolute_then_relative_error(self):
        for actual, predicted, ok in ((.02, .05, True), (.02, .051, False),
                                      (.3, .33, True), (2, 2.21, False)):
            result, = check([("case", "old", actual, predicted, True)])
            self.assertEqual(result["ok"], ok)

    def test_wrong_order_fails_even_with_two_close_totals(self):
        rows = [("pair", "a", 1, 1.09, True), ("pair", "b", 1.11, 1.08, False)]
        with patch.object(emulator, "cases", return_value=rows), redirect_stdout(io.StringIO()):
            self.assertEqual(emulator.main(["check"]), 1)
        rows[1] = ("pair", "b", 1.1, 1.08, False)
        self.assertTrue(all(r["ok"] for r in check(rows)))


class Days(unittest.TestCase):
    def test_same_day_via_cli(self):
        with redirect_stdout(io.StringIO()) as output:
            emulator.main(["compare", "--rules", "old", "scratch", "--json"])
        stock, scratch = json.loads(output.getvalue())
        self.assertAlmostEqual(stock["gb"], 16.869564416)
        self.assertAlmostEqual(scratch["gb"], 5.449945088)
        self.assertAlmostEqual(scratch["discard"], 16.995950592)

    def test_all_rules_stay_in_budget_and_charge_copies(self):
        for rule in RULES:
            with self.subTest(rule=rule):
                row = day(rule, "ruff", 64, 8, "shared", 2, 48)
                self.assertLessEqual(row["reserved"], 16 + 1e-7)
                self.assertLessEqual(row["peak"], 16 + 1e-7)
                self.assertAlmostEqual(row["gb"], sum(row[k] for k in ("incremental", "save", "other", "programs")))
                if rule == "save":
                    self.assertAlmostEqual(row["save"], 23.222853632)

    def test_wide_edits_do_not_follow_the_owner_rotation(self):
        for seed in (913, 1729, 4099):
            for trees in (4, 8):
                visits = list(calendar(trees, "mixed", 1000, seed))
                self.assertEqual(visits, list(calendar(trees, "mixed", 1000, seed)))
                wide = [owner for owner, kind in visits if kind == "shared"]
                self.assertEqual(len(wide), 250)
                self.assertEqual(set(wide), set(range(1, trees + 1)))
                hot = list(calendar(trees, "hot", 1000, seed))
                self.assertEqual([k for _, k in visits], [k for _, k in hot])

    def test_no_double_writer_or_mixed_parallel_day(self):
        with self.assertRaises(ValueError):
            Cache("old", 8).batch(profiles("ruff")["shared"], [1, 1], 4)
        with self.assertRaises(ValueError):
            day("old", "ruff", 64, 4, "random", 2, 5)


if __name__ == "__main__":
    unittest.main()
