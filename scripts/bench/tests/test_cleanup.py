"""A failed adapter cleanup cannot produce a usable timing."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import jobs
import checkouts


class Cleanup(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("BENCH_PRIVATE_DIR"), "no private adapter inventory")
    def test_shared_cleanup_does_not_name_private_adapters(self):
        source = Path(checkouts.__file__).read_text()
        for adapter in (Path(os.environ["BENCH_PRIVATE_DIR"]) / "repos").glob("*.sh"):
            if not adapter.stem.startswith("_"):
                self.assertNotIn(adapter.stem, source)

    def test_failed_adapter_hook_is_fatal(self):
        def fake(repo, command, check=True):
            if check:
                raise subprocess.CalledProcessError(1, command)
        with patch.object(jobs, "adapter_call", fake), self.assertRaises(subprocess.CalledProcessError):
            jobs.after_sample("toy", "own", Path("fixture"))

    def test_all_lanes_attempt_cleanup_and_failure_quarantines_the_sample(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "01"
            out.mkdir()
            (out / "metrics.json").write_text('{"exit": 0}')
            with patch.object(jobs, "BLOCK"), patch.object(checkouts, "adapter_call", side_effect=[subprocess.CalledProcessError(1, "hook"), None]) as call:
                with self.assertRaises(subprocess.CalledProcessError):
                    checkouts.cleanup_worktrees("toy", ["one", "two"], out)
                self.assertEqual(call.call_count, 2)
            self.assertFalse(out.exists())

    def test_cleanup_failure_drops_the_tool_and_quarantines_lane_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "toy/01"
            out.mkdir(parents=True)
            lane = out.with_name("01.lanes-1.log")
            lane.touch()
            with patch.object(jobs, "BLOCK", create=True) as block, patch.object(
                    checkouts, "adapter_call", side_effect=subprocess.CalledProcessError(1, "cleanup")):
                with self.assertRaises(subprocess.CalledProcessError):
                    checkouts.cleanup_worktrees("fixture", ["one"], out)
                block.drop.assert_called_once()
            self.assertFalse(lane.exists())


if __name__ == "__main__":
    unittest.main()
