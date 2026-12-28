import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from history.ceiling import minimum
from history.replay import shapes
from model import Edit, Name


class Future(unittest.TestCase):
    def test_both_granularities_reach_fixed_writes(self):
        make = shapes({"a": (3e9, 2e9, 1e9, 0), "b": (3e9, 2e9, 1e9, 0)})
        turns = [(tree, make(frozenset("ab"))) for tree in (1, 2, 3, 1, 2)]
        for whole in (True, False):
            result = minimum(iter(turns), 64, "fastgate", whole)
            self.assertAlmostEqual(result["gb"], 10)
            self.assertGreater(result["discard"], 0)
            self.assertLessEqual(result["reserved"], 16)
            self.assertAlmostEqual(minimum(turns, 32, "fastgate", whole)["gb"], 30)

    def test_no_optimality_claim_when_a_session_will_not_fit(self):
        edit = Edit({"huge": Name(18, 18, 2, 2)}, 1, 0)
        for whole in (True, False):
            with self.assertRaisesRegex(ValueError, "did not prove"):
                minimum([(1, edit)], 64, "fastgate", whole)


if __name__ == "__main__":
    unittest.main()
