"""A failed adapter cleanup cannot produce a usable timing."""
from pathlib import Path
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
            with patch.object(checkouts, "adapter_call", side_effect=[subprocess.CalledProcessError(1, "hook"), None]) as call:
                with self.assertRaises(subprocess.CalledProcessError):
                    checkouts.cleanup_worktrees("toy", ["one", "two"], out)
                self.assertEqual(call.call_count, 2)
            self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
