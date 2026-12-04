"""Prove that only the recorded product version changed."""

import re
import subprocess
import sys

VERSION = "apps/fastgate/VERSION"
RECORD = re.compile(rb"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\n")


def git(*args):
    return subprocess.check_output(["git", *args])


def from_commit(commit):
    mode = git("ls-tree", "-z", commit, "--", VERSION).split(b" ", 1)[0]
    if mode != b"100644":
        raise ValueError(f"{VERSION} is not a non-executable file in {commit}")
    prefix = git("rev-parse", "--show-prefix").decode().removesuffix("\n")
    return git("cat-file", "blob", f"{commit}:{prefix}{VERSION}")


def main(mode, base, value):
    if mode != "commit":
        raise ValueError("choose commit proof")
    names = git("diff", "--name-only", "-z", "--no-renames", base, value, "--")
    if names != VERSION.encode() + b"\0":
        return False
    old, new = from_commit(base), from_commit(value)
    return old != new and bool(RECORD.fullmatch(old) and RECORD.fullmatch(new))


if __name__ == "__main__":
    try:
        proved = main(*sys.argv[1:])
    except (OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        print(f"version proof unavailable: {error}", file=sys.stderr)
        sys.exit(1)
    sys.exit(0 if proved else 1)
