import io
import json
import sys
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import emulator
from history.ceiling import lookahead
from history.replay import shapes
from model import Cache


class DropPrice(unittest.TestCase):
    def setUp(self):
        self.make = shapes({"a": (1e9, .5e9, .2e9, .1e9),
                            "b": (1e9, 1e9, .5e9, .5e9)})
        self.a = self.make(frozenset("a"))
        self.b = self.make(frozenset("b"))
        self.ram = Cache("old", 16, drop_price=.5)

    def test_age_tracks_distinct_changes_until_that_owner_returns(self):
        for edit in (self.a, self.a, self.b):
            self.ram.batch(edit, [1], 10)
        self.ram.release(1, count=True)
        self.assertEqual(self.ram.batch(self.b, [2], 10)["rebuild"], 0)
        row = self.ram.batch(self.b, [1], 10)
        self.assertAlmostEqual(row["rebuild"], .4)
        self.assertAlmostEqual(row["gb"], 1.4)
        self.assertEqual(self.ram.seeds.rebuilt, 1)
        self.assertEqual(self.ram.seeds.overlap, 2)
        self.assertEqual(self.ram.batch(self.b, [1], 10)["rebuild"], 0)

    def test_disk_write_refreshes_old_ram_edit(self):
        self.ram.batch(self.a, [1], 10)
        self.ram.batch(self.a, [1], 0)
        self.ram.release(1)
        self.assertEqual(self.ram.batch(self.b, [1], 10)["rebuild"], 0)

    def test_single_package_drop_keeps_other_session(self):
        self.ram.batch(self.make(frozenset("ab")), [1], 10)
        self.ram.drop((1, "a"))
        self.assertIn((1, "b"), self.ram.dirty)
        self.assertAlmostEqual(self.ram.batch(self.b, [1], 10)["rebuild"], .4)

    def test_save_refreshes_seed_and_does_not_bill_a_rebuild(self):
        ram = Cache("save", 5, drop_price=1)
        ram.batch(self.a, [1], 10)
        self.assertGreater(ram.batch(self.b, [2], 10)["save"], 0)
        self.assertNotIn((1, "a"), ram.seeds.changed)
        self.assertEqual(ram.batch(self.b, [1], 10)["rebuild"], 0)

    def test_lru_and_oldest_session_differ(self):
        ram = Cache("lru", 16)
        for tree, edit in [(1, self.a), (2, self.a), (1, self.b)]:
            ram.batch(edit, [tree], 10)
        self.assertEqual(ram.victim("oldest"), 1)
        self.assertEqual(ram.victim("idle"), 2)

    def test_future_replay_prices_both_kinds_of_drop(self):
        make = shapes({"a": (3e9, 2e9, 1e9, 0), "b": (3e9, 2e9, 1e9, 0)})
        a, b = make(frozenset("a")), make(frozenset("b"))
        turns = [(1, a), (2, a), (3, a), (1, b), (2, b)]
        for whole in (True, False):
            free = lookahead(turns, 64, "fastgate", whole)
            paid = lookahead(turns, 64, "fastgate", whole, .25)
            self.assertGreater(paid["rebuild"], 0)
            self.assertAlmostEqual(paid["gb"], free["gb"] + paid["rebuild"])

    def test_cli_prices_are_linear_and_do_not_change_placement(self):
        def compare(price):
            with redirect_stdout(io.StringIO()) as output:
                emulator.main(["compare", "--rules", "roll", "--kind", "mixed", "--trees", "8",
                               "--edits", "100", "--json", "--drop-price", str(price)])
            return json.loads(output.getvalue())[0]
        free, half, full = map(compare, (0, .5, 1))
        self.assertGreater(full["rebuild"], 0)
        self.assertAlmostEqual(half["gb"], free["gb"] + .5 * full["rebuild"])
        self.assertEqual(free["discard"], full["discard"])

    def test_invalid_price_fails(self):
        for price in (-1, float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                Cache("old", 16, drop_price=price)


if __name__ == "__main__":
    unittest.main()
