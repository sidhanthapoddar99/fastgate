#!/usr/bin/env python3
"""Generate Abseil benchmark boundaries from a checkout with a configured CMake build.

Run gen-abseil-cpp.py CHECKOUT OUT. Each target builds once and runs its package's
CTest suite. All targets request eight threads to avoid concurrent builds.
A package's tests use its own files, their direct includes and all transitive
library includes. Keeping test sources separate avoids cycles among libraries
that use each other only in tests.
"""
import json
from pathlib import Path
import os
import re
import subprocess
import sys

root, out = sys.argv[1], sys.argv[2]
absl = os.path.join(root, "absl")
packages = sorted(d for d in os.listdir(absl)
                  if os.path.isdir(os.path.join(absl, d)) and d != "copts")
INCLUDE = re.compile(r'#include "absl/(\w+)/')


def is_test(path):
    name = os.path.basename(path)
    return "test" in name or "benchmark" in name or "mock" in name or "/testing/" in path


library = {p: set() for p in packages}
every = {p: {p} for p in packages}
for p in packages:
    for folder, _, files in os.walk(os.path.join(absl, p)):
        for f in files:
            if f.endswith((".h", ".cc", ".inc")):
                path = os.path.join(folder, f)
                with open(path, encoding="utf-8") as source:
                    found = {m for m in INCLUDE.findall(source.read()) if m in library and m != p}
                every[p] |= found
                if not is_test(path):
                    library[p] |= found


def compiled_by(package):
    seen, stack = set(every[package]), list(every[package])
    while stack:
        for dep in library[stack.pop()]:
            if dep not in seen:
                seen.add(dep)
                stack.append(dep)
    return seen


def has_tests(package):
    folder = os.path.join(root, "build", "absl", package)
    listing = subprocess.run(["ctest", "--test-dir", folder, "-N"], check=True,
                             stdout=subprocess.PIPE, text=True).stdout
    match = re.search(r"Total Tests: (\d+)", listing)
    if not match:
        raise ValueError(f"CTest did not report a test count for {package}")
    return int(match.group(1)) > 0


def command(package):
    """The build, the package's tests, and the report with fastgate.retries. TZDIR as abseil's CI sets it."""
    report = '"$FASTGATE_JUNIT.ctest.xml"'
    return ('export TZDIR="$PWD/absl/time/internal/cctz/testdata/zoneinfo"; '
            'cmake --build build -j"$FASTGATE_LEASE_THREADS" && '
            f'ctest --test-dir build/absl/{package} -j"$FASTGATE_LEASE_THREADS" --output-junit {report}; e=$?; '
            'python3 "$(getent passwd "$(id -u)" | cut -d: -f6)/fastgate-lab/bench/scripts/junit-merge.py" '
            f'"$FASTGATE_JUNIT" {report}; exit $e')


tested = [p for p in packages if has_tests(p)]
if not tested:
    raise ValueError("No Abseil tests found. Configure the build with ABSL_BUILD_TESTING=ON.")
closure = {a: compiled_by(a) for a in tested}

dest = Path(out)
boundaries = dest / ".fastgate/boundaries"
boundaries.mkdir(parents=True)
(dest / "fastgate.toml").write_text('[general]\nid = "abseil-cpp"\n\n[test]\nbudget = "5m"\n')
(dest / ".fastgate/.fastignore").write_text("BUILD.bazel\n*.bzl\n/absl/abseil.podspec.gen.py\n*.xcprivacy\n")
paths = ["CMakeLists.txt", "CMake/**", "absl/CMakeLists.txt", "absl/copts/**",
         "absl/time/internal/cctz/testdata/zoneinfo/**"]
(boundaries / "configuration.toml").write_text(f"paths = {json.dumps(paths)}\n")
for p in packages:
    (boundaries / f"lib-{p}.toml").write_text(
        f'paths = ["absl/{p}/**"]\nignore = ["absl/{p}/**/*_test.cc"]\n')
for p in tested:
    uses = ["configuration"] + [f"lib-{dep}" for dep in sorted(closure[p])]
    lines = [
        f'paths = ["absl/{p}/**/*_test.cc"]',
        f"uses = {json.dumps(uses)}",
        "",
        f"[target.{p}]",
        'runner = "command"',
        f"command = {json.dumps(['sh', '-c', command(p)])}",
        "junit = true",
        "threads = 8",
        'timeout = "90m"',
        "path-independent = true",
        f'description = "CTest tests under absl/{p}"',
        "",
    ]
    (boundaries / f"tests-{p}.toml").write_text("\n".join(lines))
print(f"{len(tested)} targets: {' '.join(tested)}")
