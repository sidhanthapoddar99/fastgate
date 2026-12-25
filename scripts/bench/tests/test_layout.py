"""Plan checks that need no checkout or benchmark server."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import adapter
import preflight

CONFIGS = adapter.PROJECTS / "configs"


class Folder(unittest.TestCase):
    """A test with a folder of its own."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def write(self, *paths):
        for path in paths:
            file = self.root / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.touch()


class Files(Folder):
    def test_a_config_is_all_of_its_folder_but_what_belongs_to_one_checkout(self):
        self.assertEqual(adapter.config_files(self.root), [])
        config = [".fastgate/boundaries/a.yaml", ".fastgate/fastgate.yaml", ".fastgate/languages/c.yaml",
                  ".fastgate/scripts/data.toml", ".fastgate/scripts/db/copy.sh", ".fastignore"]
        self.write(*config, ".fastgate/local/fastgate.yaml", "src/main.rs")
        self.assertEqual(sorted(adapter.config_files(self.root)), config)


class Homes(Folder):
    """The settings of the measured fastgate's own home, which only change the machine's share."""

    def reserve(self, home, **env):
        return subprocess.run(["bash", "-c", 'set -euo pipefail; source "$1"; fastgate_env "$2"', "_", adapter.COMMON, home],
                              env={**os.environ, **env}, text=True, capture_output=True, check=False)

    def test_an_unchanged_home_is_not_written_again(self):
        self.assertEqual(self.reserve(self.root, FG_RAM_BUDGET="14GiB").stderr, "")
        (file,) = (self.root / "fastgate").iterdir()
        self.assertEqual((file.name, file.read_text()),
                         ("fastgate.yaml", "reserve:\n  cpu: 0\nvulnerabilities:\n  enabled: false\nram:\n  budget: 14GiB\n"))
        before = file.stat().st_mtime_ns
        self.reserve(self.root, FG_RAM_BUDGET="14GiB")
        self.assertEqual(file.stat().st_mtime_ns, before)

    def test_the_user_s_own_home_is_refused(self):
        (self.root / ".fastgate").mkdir()
        (self.root / "fastgate").symlink_to(".fastgate")
        refused = self.reserve(self.root, HOME=str(self.root))
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("refusing to write the real fastgate home", refused.stderr)
        self.assertEqual(list((self.root / ".fastgate").iterdir()), [])


class Layout(Folder):
    def test_every_public_config_has_its_files(self):
        roots = [root for root in CONFIGS.iterdir() if root.is_dir() and root.name != "files"]
        self.assertGreater(len(roots), 0)
        for root in roots:
            preflight.layout(root)

    def test_a_config_without_its_main_file_or_a_boundary_is_refused(self):
        with self.assertRaisesRegex(ValueError, r"no \.fastgate/fastgate\.yaml"):
            preflight.layout(self.root)
        self.write(".fastgate/fastgate.yaml")
        with self.assertRaisesRegex(ValueError, "no boundaries"):
            preflight.layout(self.root)
        self.write(".fastgate/boundaries/a.yaml")
        preflight.layout(self.root)

    def test_the_timed_fastgate_reads_the_config_in_the_checkout(self):
        self.write(".fastgate/fastgate.yaml", ".fastgate/boundaries/rust.yaml")
        calls = []
        preflight.installed(self.root, lambda *call: calls.append(call))
        self.assertEqual(calls, [(self.root, ["fastgate", "config", "show"])])


if __name__ == "__main__":
    unittest.main()
