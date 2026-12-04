"""Prove an exact workspace version rewrite for parity selection or a landing."""

import re
import stat
import subprocess
import sys
import tomllib
from pathlib import Path

MANIFEST = "apps/fastgate/Cargo.toml"
WORKSPACE_LOCK = "apps/fastgate/Cargo.lock"
PARITY_LOCK = "tools/parity/Cargo.lock"
VERSION_FILES = {MANIFEST, WORKSPACE_LOCK, PARITY_LOCK}
CLI = "fastgate"


def git(*args):
    return subprocess.check_output(["git", *args])


def from_commit(commit, path):
    mode = git("ls-tree", "-z", commit, "--", path).split(b" ", 1)[0]
    if mode not in (b"100644", b"100755"):
        raise ValueError(f"{path} is not a regular file in {commit}")
    prefix = git("rev-parse", "--show-prefix").decode().removesuffix("\n")
    return mode, git("cat-file", "blob", f"{commit}:{prefix}{path}")


def from_worktree(path):
    file = Path(path)
    mode = file.lstat().st_mode
    if not stat.S_ISREG(mode):
        raise ValueError(f"{path} is not a regular file")
    return (b"100755" if mode & stat.S_IXUSR else b"100644"), file.read_bytes()


def version(data):
    value = tomllib.loads(data.decode())["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value):
        raise ValueError("unrecognized workspace version")
    return value


def version_field(data, value):
    escaped = re.escape(value.encode())
    normalized, count = re.subn(rb'(?m)^(version = ")' + escaped + rb'("$)',
                                rb'\g<1>0.0.0\2', data, count=1)
    if count != 1:
        raise ValueError("missing exact version field")
    return normalized


def manifest(data, value):
    sections = re.split(rb"(?m)(?=^\[)", data)
    normalized = b"".join(version_field(section, value)
                          if section.startswith(b"[workspace.package]\n") else section
                          for section in sections)
    if version(normalized) != "0.0.0":
        raise ValueError("missing workspace version field")
    return normalized


def lock(data, value):
    versions = []

    def package(match):
        entry = tomllib.loads(match[0].decode())["package"][0]
        if entry["name"] != CLI or "source" in entry:
            return match[0]
        versions.append(entry["version"])
        return version_field(match[0], value)

    normalized = re.sub(rb"(?ms)^\[\[package\]\]\n.*?(?=^\[|\Z)", package, data)
    if versions != [value]:
        raise ValueError("lockfile has no exact CLI row at the workspace version")
    return normalized


def same_except_version(read_before, read_after, paths):
    old_version = version(read_before(MANIFEST)[1])
    new_version = version(read_after(MANIFEST)[1])
    if old_version == new_version or not paths or not paths <= VERSION_FILES:
        return False
    for path in paths:
        old_mode, old = read_before(path)
        new_mode, new = read_after(path)
        normalize = manifest if path == MANIFEST else lock
        if old_mode != new_mode or old == new:
            return False
        if normalize(old, old_version) != normalize(new, new_version):
            return False
    return True


def main(mode, base, value):
    def read_before(path):
        return from_commit(base, path)

    if mode == "path":
        return same_except_version(read_before, from_worktree, {value})
    if mode == "commit":
        names = git("diff", "--name-only", "-z", "--no-renames", base, value, "--")
        paths = set(names.decode().split("\0")) - {""}
        if not {MANIFEST, WORKSPACE_LOCK} <= paths:
            return False
        return same_except_version(read_before, lambda path: from_commit(value, path), paths)
    raise ValueError("choose path or commit proof")


if __name__ == "__main__":
    try:
        proved = main(*sys.argv[1:])
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        print(f"version proof unavailable: {error}", file=sys.stderr)
        sys.exit(1)
    sys.exit(0 if proved else 1)
