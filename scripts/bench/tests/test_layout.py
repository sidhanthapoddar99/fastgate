"""Plan checks that need no checkout or benchmark server."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import adapter
import preflight


class Layout(unittest.TestCase):
    def test_all_public_configurations_are_split(self):
        for path in (adapter.PROJECTS / "configs").glob("*.fastgate.toml"):
            self.fail(f"legacy configuration {path.name}")
        self.assertGreater(len(list((adapter.PROJECTS / "configs").glob("*/fastgate.toml"))), 0)

    def test_layout_flags_a_duplicate_and_a_legacy_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            main = root / "fastgate.toml"
            main.write_text("[target.one]\nrunner = 'command'\n")
            with self.assertRaisesRegex(ValueError, "legacy"):
                preflight.layout(root)
            main.write_text("")
            b = root / ".fastgate/boundaries/test.toml"
            b.parent.mkdir(parents=True)
            b.write_text("paths = ['abc', 'abc']\n")
            with self.assertRaisesRegex(ValueError, "duplicate"):
                preflight.layout(root)

    def test_profile_packages_must_belong_to_the_workspace(self):
        profile = {"package": {"missing": {"opt-level": 0}}}
        with self.assertRaisesRegex(ValueError, "missing"):
            preflight.cargo_inventory({"packages": [], "workspace_members": []}, profile)

    def test_wrong_feature_or_integration_inventory_is_rejected(self):
        data = {"packages": [{"name": "p", "id": "p", "features": {"a": []},
                              "targets": [{"kind": ["test"], "name": "api"}]}], "workspace_members": ["p"]}
        with self.assertRaisesRegex(ValueError, "feature"):
            preflight.cargo_inventory(data, {}, [{"packages": ["p"], "features": ["b"]}])
        with self.assertRaisesRegex(ValueError, "integration"):
            preflight.cargo_inventory(data, {}, [{"packages": ["p"], "tests": ["missing"]}])


if __name__ == "__main__":
    unittest.main()
