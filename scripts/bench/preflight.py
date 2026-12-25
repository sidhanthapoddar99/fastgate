#!/usr/bin/env python3
"""Stop a run of profile arms before it starts, unless every arm tests the same project with the same
fastgate and their configs differ in nothing but [rust.test.profile] (or legacy [rust.test-profile]). Arms exist
only below 0.9.0, so they have the TOML form; _common.sh says why.

runner.py calls check() for a plan block with a "preflight" entry: {"version": "0.1.212", "commit":
"<the project's pinned commit>"}. When nothing is wrong, the configs are copied beside the results, so the run can be
repeated.
"""
import hashlib
import json
import os
import shutil
import subprocess
import tomllib

import forms

CONFIG = forms.MAIN["toml"]


def output(*command, cwd, env=None):
    return subprocess.run(command, cwd=cwd, env=env, check=True, text=True, capture_output=True).stdout


PROFILE_PREFIXES = ("rust.test.profile.", "rust.test-profile.")


def split_profile(text):
    """A home config without its test profile, and that profile."""
    home = tomllib.loads(text)
    rust = home.get("rust", {})
    test = rust.get("test", {})
    profile = test.pop("profile", None)
    if profile is None:
        profile = rust.pop("test-profile", {})
    if not test:
        rust.pop("test", None)
    if not rust:
        home.pop("rust", None)
    return home, profile


def flat(profile, prefix=""):
    """A profile's settings as `key = value` lines, a nested table such as one crate's included."""
    out = []
    for key, value in profile.items():
        if isinstance(value, dict):
            out += flat(value, f"{prefix}{key}.")
        else:
            out.append(f"{prefix}{key} = {json.dumps(value)}")
    return sorted(out)


def profile_lines(shown):
    """Normalized `key = value` lines for `[rust.test.profile]` or legacy `[rust.test-profile]`."""
    out = []
    for line in shown.splitlines():
        left = line.split("  ")[0]
        for prefix in PROFILE_PREFIXES:
            if left.startswith(prefix):
                out.append(left[len(prefix):])
                break
    return sorted(out)


def check_checkout(checkout, commit):
    problems = []
    # The tool's checkout commits its fastgate.toml (install_config says why), so HEAD may sit above
    # the pinned commit, but only by changes to the installed configuration.
    dirty = output("git", "status", "--porcelain", cwd=checkout).splitlines()
    if dirty:
        problems.append(f"git status is dirty: {dirty[:5]}")
    above = subprocess.run(["git", "merge-base", "--is-ancestor", commit, "HEAD"], cwd=checkout,
                           capture_output=True, check=False)
    if above.returncode:
        problems.append(f"the checkout is not at commit {commit}")
    else:
        changed = output("git", "diff", "--name-only", commit, "HEAD", cwd=checkout).splitlines()
        if set(changed) - forms.files(checkout, "toml").keys():
            problems.append(f"HEAD differs from commit {commit} in {changed[:5]}")
    if (checkout / "fastgate.local.toml").exists():  # Git ignores it, so git status would not say
        problems.append("the checkout holds a fastgate.local.toml")
    return problems


def check(arms, homes, keep, version, commit):
    """The problems found, and facts to log. `arms` maps a tool to its (checkout, cache home);
    `homes` holds each arm's home settings; `keep` is where the configs are copied."""
    problems, seen = [], {}
    for name in sorted(os.environ):
        if name.startswith("CARGO_PROFILE_") or name in ("RUSTFLAGS", "FASTGATE_CONFIG"):
            problems.append(f"{name} is set, so an arm would not run its own config")
    for tool, (checkout, cache_home) in arms.items():
        found = []
        try:
            found += check_checkout(checkout, commit)
            # Through mise, as the timed command runs, because mise changes PATH.
            ran = output("mise", "exec", "--", "bash", "-c", "command -v fastgate; fastgate --version", cwd=checkout)
            path, said = ran.splitlines()[-2:]
            if said.split()[-1] != version:
                found.append(f"{path} is {said}, not {version}")
            home_file = cache_home / "fastgate" / CONFIG
            home, profile = split_profile(home_file.read_text())
            if profile != split_profile((homes / f"{tool}.toml").read_text())[1]:
                found.append(f"{home_file} does not hold the arm's own profile")
            # A development binary reads its version from the checkout, so an old one can name the new
            # version. Whether it applies the arm's profile is the proof.
            shown = output("mise", "exec", "--", "env", f"FASTGATE_HOME={cache_home / 'fastgate'}", "fastgate",
                           "config", "show", cwd=checkout)
            used = profile_lines(shown)
            if used != flat(profile):
                found.append(f"fastgate applies {used or 'no profile'}, not the arm's own")
            seen[tool] = {"fastgate": f"{path} {hashlib.sha256(open(path, 'rb').read()).hexdigest()}",
                          "project config": {path: file.read_text() for path, file in forms.files(checkout, "toml").items()}, "home config": home, "profile": profile}
        except (OSError, ValueError, IndexError, subprocess.CalledProcessError) as error:
            found.append(f"could not be checked: {error} {getattr(error, 'stderr', None) or ''}".strip())
        problems += [f"{tool}: {problem}" for problem in found]
    tools = list(seen)
    for tool in tools[1:]:
        for part in ("fastgate", "project config", "home config"):
            if seen[tool][part] != seen[tools[0]][part]:
                problems.append(f"{tool}: its {part} differs from {tools[0]}'s")
    for at, tool in enumerate(tools):
        for other in tools[:at]:
            if seen[tool]["profile"] == seen[other]["profile"]:
                problems.append(f"{tool}: its profile is the same as {other}'s")
    if not problems:
        for tool, (checkout, cache_home) in arms.items():
            (keep / tool).mkdir(parents=True, exist_ok=True)
            for rel, file in forms.files(checkout, "toml").items():
                dest = keep / tool / ("project.fastgate.toml" if rel == CONFIG else rel)
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(file, dest)
            shutil.copyfile(cache_home / "fastgate" / CONFIG, keep / tool / "home.fastgate.toml")
    return problems, {"profiles": {tool: seen[tool]["profile"] for tool in tools},
                      "binary": seen[tools[0]]["fastgate"] if tools else None}


def layout(root, form):
    """Catch structural errors in every selected config before setting up any checkout, and return its targets.
    Python's standard library reads no YAML, so of that form only the files are proved here, and it returns no
    target: fastgate's own loader proves the rest in installed(), before the first sample."""
    held = forms.files(root, form)
    if forms.MAIN[form] not in held:
        raise ValueError(f"{root}: missing config directory or historical design: no {forms.MAIN[form]}")
    boundaries = [file for path, file in held.items() if path.startswith(".fastgate/boundaries/")]
    if form == "yaml":
        if not boundaries:
            raise ValueError(f"{root}: no boundaries")
        return []
    if {"boundary", "target", "ignore"} & tomllib.loads(held[CONFIG].read_text()).keys():
        raise ValueError(f"{root}: legacy inline configuration")
    targets = {}
    for p in boundaries:
        boundary = tomllib.loads(p.read_text())
        for key in ("paths", "include", "uses"):
            values = boundary.get(key, [])
            if len(values) != len(set(values)):
                raise ValueError(f"{p}: duplicate {key}")
        for name, target in boundary.get("target", {}).items():
            if name in targets:
                raise ValueError(f"{p}: duplicate target {name}")
            targets[name] = target
    if not targets:
        raise ValueError(f"{root}: no targets")
    return list(targets.values())


def cargo_inventory(metadata, profile, targets=()):
    members = set(metadata["workspace_members"])
    packages = {p["name"]: p for p in metadata["packages"] if p["id"] in members}
    available = {p["name"]: p for p in metadata["packages"]}
    missing = set(profile.get("package", {})) - available.keys() - {"*"}
    if missing:
        raise ValueError(f"profile names absent packages {sorted(missing)}")
    for target in targets:
        names = target.get("packages") or list(packages)
        unknown = set(names) - packages.keys()
        if unknown:
            raise ValueError(f"absent packages {sorted(unknown)}")
        for feature in target.get("features", []):
            package, _, flag = feature.rpartition("/")
            choices = set(names)
            if package:
                prefix = package.removesuffix("?")
                choices = {prefix} & set(names)
                choices.update(dep["name"] for name in names for dep in packages[name].get("dependencies", [])
                               if (dep.get("rename") or dep["name"]) == prefix)
            if not any(flag in available[n]["features"] for n in choices if n in available):
                raise ValueError(f"unknown feature {feature}")
        tests = target.get("tests")
        if isinstance(tests, list):
            integration = {t["name"] for n in names for t in packages[n]["targets"] if "test" in t["kind"]}
            if set(tests) - integration:
                raise ValueError(f"unknown integration tests {sorted(set(tests) - integration)}")


def installed(checkout, home, run, form):
    """Ask the timed adapter's binary in the target's own working directory."""
    targets = layout(checkout, form)
    run(checkout, ["fastgate", "config", "show"])
    home_file = home / "fastgate" / CONFIG
    profile = split_profile(home_file.read_text())[1] if home_file.is_file() else {}
    groups = {}
    for target in targets:
        if target.get("runner") == "rust":
            cwd = checkout / target.get("cwd", ".")
            manifest = checkout / target["manifest"] if "manifest" in target else cwd / "Cargo.toml"
            groups.setdefault((cwd, manifest), []).append(target)
    for (cwd, manifest), rust in groups.items():
        words = ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
                 "--manifest-path", str(manifest)]
        if not profile.get("package") and not any("/" in f for t in rust for f in t.get("features", [])):
            words.append("--no-deps")
        cargo_inventory(json.loads(run(cwd, words)), profile, rust)
