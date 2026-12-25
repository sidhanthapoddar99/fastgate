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
import forms
import preflight

CONFIGS = adapter.PROJECTS / "configs"


def write(root, **files):
    """Files of a config, whose paths are the keywords with `__` for a slash and `_` for a dot."""
    for path, text in files.items():
        file = root / path.replace("__", "/").replace("_", ".")
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)


class Forms(unittest.TestCase):
    """The version of the fastgate on PATH picks the form, and both forms lie in one folder."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def form_of(self, version):
        program = self.root / "fastgate"
        program.write_text(f"#!/bin/sh\necho fastgate {version}\n")
        program.chmod(0o755)
        return subprocess.run(["bash", "-c", 'source "$1"; config_form && echo "$CONFIG_FORM"', "_", forms.COMMON],
                              env=dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}"), text=True,
                              capture_output=True, check=True).stdout.strip()

    def test_the_new_form_begins_with_0_9_0(self):
        said = {version: self.form_of(version) for version in
                ("0.1.216", "0.8.1", "0.8.10", "0.9.0", "0.9.0-try", "0.9.1", "0.10.0", "1.0.0")}
        self.assertEqual([version for version, form in said.items() if form == "toml"], ["0.1.216", "0.8.1", "0.8.10"])

    def test_each_form_takes_its_own_files_of_one_folder(self):
        write(self.root, fastgate_toml="", _fastgate__boundaries__a_toml="", _fastgate__reads_toml="", _fastignore="old",
              _fastgate__fastgate_yaml="", _fastgate__boundaries__a_yaml="", _fastgate__languages__c_yaml="",
              _fastgate__scripts__db__copy_sh="", _fastgate__scripts__data_toml="", _fastgate__local__fastgate_yaml="")
        self.assertEqual(sorted(forms.files(self.root, "toml")),
                         [".fastgate/boundaries/a.toml", ".fastgate/reads.toml", ".fastignore", "fastgate.toml"])
        new = [".fastgate/boundaries/a.yaml", ".fastgate/fastgate.yaml", ".fastgate/languages/c.yaml",
               ".fastgate/scripts/data.toml", ".fastgate/scripts/db/copy.sh", ".fastignore"]
        self.assertEqual(sorted(forms.files(self.root, "yaml")), new)
        self.assertEqual(forms.files(self.root, "yaml")[".fastignore"].read_text(), "old")
        (self.root / ".fastignore-0.9").write_text("new")
        self.assertEqual(sorted(forms.files(self.root, "yaml")), new)
        self.assertEqual({form: forms.files(self.root, form)[".fastignore"].read_text() for form in forms.MAIN},
                         {"toml": "old", "yaml": "new"})


class Homes(unittest.TestCase):
    """The settings of the measured fastgate's own home, which only change the machine's share."""

    def reserve(self, home, form, tool="fastgate", **env):
        return subprocess.run(["bash", "-c", 'set -euo pipefail; source "$1"; CONFIG_FORM=$2 CONFIGS=$4; fastgate_env "$3" "$5"',
                               "_", forms.COMMON, form, home, home, tool], env={**os.environ, **env}, text=True,
                              capture_output=True, check=False)

    def test_each_form_has_its_home_and_an_unchanged_one_is_not_written_again(self):
        wanted = {"toml": '[reserve]\ncpu = "0"\n[vulnerabilities]\nenabled = false\n[builds]\nram-budget = "14GiB"\n',
                  "yaml": "reserve:\n  cpu: 0\nvulnerabilities:\n  enabled: false\nram:\n  budget: 14GiB\n"}
        for form, text in wanted.items():
            with tempfile.TemporaryDirectory() as home:
                self.assertEqual(self.reserve(home, form, FG_RAM_BUDGET="14GiB").stderr, "")
                (file,) = Path(home, "fastgate").iterdir()
                self.assertEqual((file.name, file.read_text()), (f"fastgate.{form}", text))
                before = file.stat().st_mtime_ns
                self.reserve(home, form, FG_RAM_BUDGET="14GiB")
                self.assertEqual(file.stat().st_mtime_ns, before)

    def test_a_profile_arm_needs_the_old_form(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp, "fastgate-arm-a")
            write(home, homes__fastgate_arm_a_toml="")
            (home / "homes/fastgate-arm-a.toml").write_text("[rust.test.profile]\ndebug = 2\n")
            self.assertEqual(self.reserve(home, "toml", "fastgate-arm-a").returncode, 0)
            self.assertIn("debug = 2", (home / "fastgate/fastgate.toml").read_text())
            refused = self.reserve(home, "yaml", "fastgate-arm-a")
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("a profile arm needs a fastgate below 0.9.0", refused.stderr)


class Layout(unittest.TestCase):
    def test_all_public_configurations_are_split(self):
        for path in CONFIGS.glob("*.fastgate.toml"):
            self.fail(f"legacy configuration {path.name}")
        for form, name in forms.MAIN.items():
            roots = [root for root in CONFIGS.iterdir() if (root / name).is_file()]
            self.assertGreater(len(roots), 0, form)
            for root in roots:
                preflight.layout(root, form)

    def test_layout_flags_a_duplicate_and_a_legacy_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            main = root / "fastgate.toml"
            main.write_text("[target.one]\nrunner = 'command'\n")
            with self.assertRaisesRegex(ValueError, "legacy"):
                preflight.layout(root, "toml")
            main.write_text("")
            write(root, _fastgate__boundaries__test_toml="paths = ['abc', 'abc']\n")
            with self.assertRaisesRegex(ValueError, "duplicate"):
                preflight.layout(root, "toml")
            with self.assertRaisesRegex(ValueError, r"no \.fastgate/fastgate\.yaml"):
                preflight.layout(root, "yaml")
            write(root, _fastgate__fastgate_yaml="id: toy\n")
            with self.assertRaisesRegex(ValueError, "no boundaries"):
                preflight.layout(root, "yaml")

    def test_external_package_and_optional_dependency_feature(self):
        data = {"packages": [{"name": "app", "id": "p", "dependencies": [{"name": "lib", "rename": "dep"}],
                              "features": {}, "targets": []}, {"name": "lib", "id": "d", "features": {"tls": []}}],
                "workspace_members": ["p"]}
        preflight.cargo_inventory(data, {"package": {"lib": {}}}, [{"packages": ["app"], "features": ["dep?/tls"]}])

    def test_preflight_uses_the_runner_environment_and_manifest_without_a_home_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "sub").mkdir()
            write(root, fastgate_toml="", _fastgate__fastgate_yaml="", _fastgate__boundaries__rust_yaml="",
                  _fastgate__boundaries__rust_toml="[target.one]\nrunner='rust'\ncwd='sub'\nmanifest='sub/Cargo.toml'\n")
            calls = []
            def run(cwd, words):
                calls.append((cwd, words))
                return '{"packages": [], "workspace_members": []}'
            preflight.installed(root, root / "no-home", run, "toml")
            self.assertEqual(calls[0], (root, ["fastgate", "config", "show"]))
            cwd, words = calls[1]
            self.assertEqual(cwd, root / "sub")
            self.assertEqual(words[words.index("--manifest-path") + 1], str(root / "sub/Cargo.toml"))
            calls.clear()
            preflight.installed(root, root / "no-home", run, "yaml")    # its own loader judges the whole config
            self.assertEqual(calls, [(root, ["fastgate", "config", "show"])])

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
