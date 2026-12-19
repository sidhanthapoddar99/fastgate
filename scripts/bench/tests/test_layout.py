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

    def test_external_package_and_optional_dependency_feature(self):
        data = {"packages": [{"name": "app", "id": "p", "dependencies": [{"name": "lib", "rename": "dep"}],
                              "features": {}, "targets": []}, {"name": "lib", "id": "d", "features": {"tls": []}}],
                "workspace_members": ["p"]}
        preflight.cargo_inventory(data, {"package": {"lib": {}}}, [{"packages": ["app"], "features": ["dep?/tls"]}])

    def test_preflight_uses_the_runner_environment_and_manifest_without_a_home_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "fastgate.toml").touch()
            (root / "sub").mkdir()
            folder = root / ".fastgate/boundaries"
            folder.mkdir(parents=True)
            (folder / "rust.toml").write_text("[target.one]\nrunner='rust'\ncwd='sub'\nmanifest='sub/Cargo.toml'\n")
            calls = []
            def run(cwd, words):
                calls.append((cwd, words))
                return '{"packages": [], "workspace_members": []}'
            preflight.installed(root, root / "no-home", run)
            self.assertEqual(calls[0], (root, ["fastgate", "config", "show"]))
            cwd, words = calls[1]
            self.assertEqual(cwd, root / "sub")
            self.assertEqual(words[words.index("--manifest-path") + 1], str(root / "sub/Cargo.toml"))

    def test_profile_packages_must_belong_to_the_workspace(self):
        profile = {"package": {"missing": {"opt-level": 0}}}
        with self.assertRaisesRegex(ValueError, "missing"):
            preflight.cargo_inventory({"packages": [], "workspace_members": []}, profile)

    def test_wrong_feature_or_integration_inventory_is_rejected(self):
        data = {"packages": [{"name": "p", "id": "p", "features": {"a": []},
                              "targets": [{"kind": ["test"], "name": "api"}]}], "workspace_members": ["p"]}
        preflight.cargo_inventory(data, {}, [{"packages": ["p"], "tests": ["api"]},
                                             {"packages": ["p"], "features": ["a"]}])
        with self.assertRaisesRegex(ValueError, "feature"):
            preflight.cargo_inventory(data, {}, [{"packages": ["p"], "features": ["b"]}])
        with self.assertRaisesRegex(ValueError, "integration"):
            preflight.cargo_inventory(data, {}, [{"packages": ["p"], "tests": ["missing"]}])


if __name__ == "__main__":
    unittest.main()
