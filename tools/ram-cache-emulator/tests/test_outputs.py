import sys
import unittest
from dataclasses import replace
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from history.replay import shapes
from retention.mixed import ruff
from retention.outputs import Day, replay, STEPS, Turn


class Outputs(unittest.TestCase):
    def setUp(self):
        make = shapes({"unit": (1e9, .6e9, .4e9, 0)})
        self.setup = Turn(1, 0, 1, make(frozenset(["unit"])), {"unit": (.4, .4)}, True, setup=True)

    def test_failed_program_is_durable(self):
        row = replay([replace(self.setup, passed=False)], "ruff", 8, STEPS["programs"])
        self.assertEqual(row["program_saving"], 0)
        self.assertEqual(row["gb"], 1)

    def test_active_run_and_replacement_both_count(self):
        day = Day(8, "ruff", STEPS["all"], pressure=True)
        long = replace(self.setup, finish=10, tests={"unit": (.4, 4)})
        day.run(long)
        day.run(replace(long, start=2, finish=3))
        self.assertEqual(day.stats["program_saving"], .4)
        day.run(replace(long, tree=2, start=4, finish=5))
        self.assertEqual(day.stats["program_saving"], .4)
        self.assertLessEqual(day.stats["peak"], 8)
        with self.assertRaises(ValueError):
            day.reboot()

    def test_drop_only_charges_a_later_return(self):
        turns = [replace(self.setup, tree=i + 1, start=i, finish=i + 1, tests={"unit": (.4, 5)})
                 for i in range(2)]
        cold = replay(turns, "ruff", 8, STEPS["programs"], pressure=True)
        self.assertEqual(cold["pressure_drops"], 1)
        self.assertEqual(cold["seconds"], 0)
        turns.append(replace(self.setup, start=2, finish=3, setup=False, wide=False))
        row = replay(turns, "ruff", 8, STEPS["programs"], pressure=True)
        self.assertEqual(row["pressure_program"], 1)
        self.assertAlmostEqual(row["seconds"], 14.55)
        self.assertGreater(row["extra_gb"], 3.5)

    def test_removing_a_seed_cannot_undo_a_write(self):
        turns = ruff(4, 913)
        stock = replay(turns, "ruff", 32, STEPS["stock"])
        remove = replay(turns, "ruff", 32, STEPS["remove"])
        self.assertEqual(stock["gb"], remove["gb"])
        self.assertEqual(remove["seconds"], 0)
        restart = replay(turns, "ruff", 32, STEPS["remove"], restart=True)
        self.assertGreater(restart["restart_note"], 0)
        self.assertGreater(restart["seconds"], 0)

    def test_setup_and_twenty_edits_per_tree(self):
        turns = ruff(4, 913)
        self.assertEqual(sum(t.setup for t in turns), 4)
        self.assertEqual(sum(t.wide and not t.setup for t in turns), 20)
        self.assertAlmostEqual(sum(t.edit.link + t.edit.other + t.edit.inc for t in turns), 155.16627328)
        row = replay(turns, "ruff", 32, STEPS["all"])
        self.assertLessEqual(row["peak"], 32)
        self.assertGreater(row["peak"], 24)
        self.assertEqual(row["seconds"], 0)

    def test_restart_needs_an_idle_gap(self):
        with self.assertRaises(ValueError):
            replay([self.setup, replace(self.setup, tree=2)], "ruff", 8, STEPS["all"], restart=True)


if __name__ == "__main__":
    unittest.main()
