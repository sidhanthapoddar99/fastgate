import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from model import G
from retention.whole import Build, Profile, whole_day


class WholeFolders(unittest.TestCase):
    profile = Profile(folder=1, seed=2, prepare=3, restore=4, stale=5, remove=6)

    def run_day(self, builds, gb=2, clear=False, restart=False):
        return whole_day(builds, self.profile, gb / G, clear=clear, restart=restart)

    def test_active_test_keeps_folder_but_releases_compiler_growth(self):
        turns = [Build(1, 0, 2, 5, .5, .1), Build(2, 1, 2, 3, .5, .2),
                 Build(3, 2, 3, 4, .5, .3)]
        d = self.run_day(turns, 2.5)
        self.assertEqual(d["loads"], 2)
        self.assertEqual(d["spills"], 1)
        self.assertAlmostEqual(d["gb"], 2 + .6 + .5)
        self.assertAlmostEqual(d["peak"] * G, 2.5)
        self.assertEqual(d["seconds"], 3 + 2 * 4 + 3 * 5)

    def test_oldest_idle_is_lost_even_if_used_again(self):
        turns = [Build(tree, i, i + 1, i + 1, 0, 0)
                 for i, tree in enumerate([1, 2, 1, 3, 1, 2])]
        d = self.run_day(turns)
        self.assertEqual((d["loads"], d["drops"], d["spills"]), (4, 2, 0))
        self.assertEqual(d["gb"], 2)
        self.assertEqual(d["seconds"], 3 + 4 * (4 + 5) + 2 * 6)

    def test_last_use_clear_can_spare_a_reload(self):
        turns = [Build(tree, i, i + 1, i + 1, 0, 0)
                 for i, tree in enumerate([1, 2, 3, 1])]
        normal, best = (self.run_day(turns, clear=flag) for flag in (False, True))
        self.assertEqual(normal["loads"], 4)
        self.assertEqual(best["loads"], 3)
        self.assertEqual(best["clears"], 3)
        self.assertEqual(normal["gb"], best["gb"])

    def test_restart_reloads_but_writes_only_one_seed(self):
        turns = [Build(1, i, i + 1, i + 1, .5, 1) for i in range(4)]
        d = self.run_day(turns, restart=True)
        self.assertEqual((d["loads"], d["restart_losses"]), (2, 1))
        self.assertEqual(d["gb"], 6)
        self.assertEqual(d["seconds"], 3 + 2 * (4 + 5))

    def test_old_reader_cannot_replace_the_new_version(self):
        turns = [Build(1, 0, 1, 5, 0, 0), Build(1, 1, 2, 3, 0, 0),
                 Build(2, 3, 4, 4, 0, 0), Build(1, 6, 7, 7, 0, 0)]
        d = self.run_day(turns)
        self.assertEqual(d["loads"], 4)
        self.assertEqual(d["drops"], 2)

    def test_oversize_spill_does_not_evict_unrelated_idle_folder(self):
        turns = [Build(1, 0, 1, 1, 0, 0), Build(2, 2, 3, 3, 2, .25),
                 Build(1, 3, 4, 4, 0, 0)]
        d = self.run_day(turns)
        self.assertEqual(d["loads"], 1)
        self.assertEqual(d["gb"], 4.25)
        self.assertEqual(d["drops"], 0)

    def test_one_byte_over_budget_spills_and_invalidates_older_copy(self):
        turns = [Build(1, 0, 1, 1, 1, 0), Build(1, 1, 2, 2, 1 + 1e-9, 0),
                 Build(1, 2, 3, 3, 1, 0)]
        d = self.run_day(turns)
        self.assertEqual((d["loads"], d["drops"], d["spills"]), (2, 1, 1))
        self.assertEqual(d["gb"], 3 + 1e-9)
        half = whole_day(turns, self.profile, 2 / G, growth=.5, restart=False)
        self.assertEqual((half["loads"], half["spills"]), (1, 0))

    def test_unknown_sizes_and_bad_intervals_are_errors(self):
        for b in [Build(1, 0, 3, 2, 0, 0), Build(1, 0, 1, 2, float("nan"), 0)]:
            with self.assertRaises(ValueError):
                self.run_day([b])


if __name__ == "__main__":
    unittest.main()
