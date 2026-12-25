"""The bridge from the bench scripts to one project's Bash adapter: where its files are, and how to ask it.

Nothing here starts a timed run. runner.py and broken.py import it.
"""

import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess

import forms

LAB = Path(os.environ.get("FG_LAB") or Path.home() / "fastgate-lab")
SCRIPTS = Path(__file__).resolve().parent
RESULTS = Path(os.environ.get("FG_RESULTS") or LAB / "bench" / "results")
PROJECTS = SCRIPTS / "projects"
PRIVATE = os.environ.get("BENCH_PRIVATE_DIR")
# The FG_ names that an adapter, or a tool that one starts, reads. Every other FG_ name, and
# BENCH_PRIVATE_DIR, is the harness's own, such as where its results go.
TOOL_READS = {"FG_LAB", "FG_RAM_BUDGET", "FG_GRADLE_BUILD_CACHE"}


def harness_only(name):
    return name == "BENCH_PRIVATE_DIR" or name.startswith("FG_") and name not in TOOL_READS


def sample_env(repo, tool):
    """The one environment of a tool's warm-up and timed runs. A pass key holds all of it, so a
    variable that only one of the two sets makes every stored pass miss, and a variable of the harness
    itself, such as the results folder, makes a pass that one plan stored miss in the next."""
    kept = {name: value for name, value in os.environ.items() if not harness_only(name)}
    return dict(kept, LC_ALL="C", BENCH_REPO=repo, BENCH_TOOL=tool)


def project_root(repo):
    """The folder whose repos/ holds the repo's adapter. Two adapters of one name are an error,
    because picking one would hide which project ran."""
    roots = [PROJECTS] + ([Path(PRIVATE)] if PRIVATE else [])
    found = [root for root in roots if (root / "repos" / f"{repo}.sh").is_file()]
    if len(found) != 1:
        raise RuntimeError(f"{repo}: {len(found)} adapters in {', '.join(map(str, roots))}, not one")
    return found[0]


def with_adapter(repo, body):
    """Bash text that loads the repo's adapter, then runs `body`. It names the config's form, so that a timed
    run need not ask fastgate for it. Without a fastgate, only the helpers that need the form fail."""
    root = project_root(repo)
    try:
        form = forms.current()
    except RuntimeError:
        form = ""
    return (f"set -euo pipefail; CONFIG_FORM={form}; export CONFIGS={shlex.quote(str(root / 'configs'))}; "
            f"BENCH_COMMON={shlex.quote(str(PROJECTS / 'repos' / '_common.sh'))}; "
            f"source {shlex.quote(str(root / 'repos' / (repo + '.sh')))}; {body}")


def adapter_call(repo, body, cwd=None, check=True, capture=False, env=None):
    """Run Bash with the repo's adapter sourced. `body` is Bash text. It has no time limit, so it is for
    quick questions and clean-ups; anything that installs, builds or tests goes through limited() of jobs.py."""
    return subprocess.run(["bash", "-c", with_adapter(repo, body)], cwd=cwd, check=check, text=True, env=env,
                          capture_output=capture)


def adapter_value(repo, expression):
    """The words `expression` gives. They are split at NUL, because an edit may be several lines."""
    return adapter_call(repo, f"printf '%s\\0' {expression}", capture=True).stdout.split("\0")[:-1]


def tool_dir(repo, tool):
    return LAB / "tools" / repo / tool


def tool_home(repo, tool):
    return LAB / "home" / repo / tool


def is_fastgate(tool):
    return tool == "fastgate" or tool.startswith("fastgate-")


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def git(checkout, *arguments):
    return subprocess.run(["git", "-C", str(checkout), *arguments], check=True, text=True,
                          capture_output=True).stdout


def config_state(repo, tool, checkout):
    """The config the next run of `tool` will read, proved to be the one that configs/ holds now, in the form
    that this fastgate reads.

    install_config notes the config's name and its extra files in the checkout's Git folder. When configs/
    has changed since, or the checkout's copy has, the config is installed again. Returns its name and
    hash, and whether it was installed again. A fastgate tool with no note is an error, because nobody
    could say which config it ran."""
    note = Path(git(checkout, "rev-parse", "--path-format=absolute", "--git-path", "fastgate-bench-config").strip())
    if not note.is_file():
        if is_fastgate(tool):
            raise RuntimeError(f"{repo}/{tool}: the adapter installed no config in {checkout}")
        return {}
    name, *recorded = note.read_text().split()
    configs, form = project_root(repo) / "configs", forms.current()
    root = configs / name
    manifest = root / "extra-files"
    extra = manifest.read_text().splitlines() if manifest.is_file() else recorded
    own = forms.files(root, form)
    expected = {path: sha256(file) for path, file in own.items()}
    expected.update({file: sha256(configs / "files" / file) for file in extra})

    def stale():
        if own.keys() != forms.files(checkout, form).keys():
            return ["config file inventory"]
        differs = [file for file, digest in expected.items()
                   if not (Path(checkout) / file).is_file() or digest != sha256(Path(checkout) / file)]
        return differs or git(checkout, "status", "--porcelain", "--", *expected).splitlines()

    again = extra != recorded or bool(stale())
    if again:
        adapter_call(repo, shlex.join(["install_config", str(checkout), name, *extra]), capture=True)
        if left := stale():
            raise RuntimeError(f"{repo}/{tool}: {left} in {checkout} still differs from {configs}")
    return {"config": name, "config_form": form, "config_sha256": hashlib.sha256(json.dumps(expected, sort_keys=True).encode()).hexdigest(), "config_reinstalled": again}
