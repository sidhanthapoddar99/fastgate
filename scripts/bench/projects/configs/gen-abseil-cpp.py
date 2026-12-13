#!/usr/bin/env python3
"""Write abseil-cpp-long.fastgate.toml from an abseil-cpp checkout with a configured CMake build.

Usage: gen-abseil-cpp.py CHECKOUT OUT

One target per absl/<package> that has CTest tests; each runs `cmake --build build` (a no-op once
the first target has built the tree) and then `ctest` in that package's build folder. Every target
reserves all 8 threads, so they run one at a time and two builds never share the build folder.
There is no shared `needs` step: a step forces fastgate's serial path, which asks only the 4 GiB
first-run memory and stops abseil's build (FG8024), and a target with `needs` is never reused.
junit-merge.py gives each passing CTest case fastgate.retries = 0, which result reuse needs.
Selection comes from #include lines:
- an edit to a package's *_test.cc selects only that package;
- any other edit in package B selects every package A whose tests compile B: A's own files'
  includes, followed through the non-test (library) includes of each included package.
"""
import json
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
                found = {m for m in INCLUDE.findall(open(path, errors="ignore").read())
                         if m in library and m != p}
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
    listing = subprocess.run(["ctest", "--test-dir", os.path.join(root, "build", "absl", package), "-N"],
                             capture_output=True, text=True).stdout
    match = re.search(r"Total Tests: (\d+)", listing)
    return bool(match and int(match.group(1)))


def command(package):
    """The build, the package's tests, and the report with fastgate.retries. TZDIR as abseil's CI sets it."""
    report = '"$FASTGATE_JUNIT.ctest.xml"'
    return ('export TZDIR="$PWD/absl/time/internal/cctz/testdata/zoneinfo"; '
            'cmake --build build -j"$FASTGATE_LEASE_THREADS" && '
            f'ctest --test-dir build/absl/{package} -j"$FASTGATE_LEASE_THREADS" --output-junit {report}; e=$?; '
            'python3 "$(getent passwd "$(id -u)" | cut -d: -f6)/fastgate-lab/bench/scripts/junit-merge.py" '
            f'"$FASTGATE_JUNIT" {report}; exit $e')


tested = [p for p in packages if has_tests(p)]
closure = {a: compiled_by(a) for a in tested}
affected = {b: sorted(a for a in tested if b in closure[a]) for b in packages}

L = ["# fastgate.toml for abseil-cpp (CMake + CTest), written by gen-abseil-cpp.py for the benchmark.",
     "# One target per absl/<package> with tests: `cmake --build build`, a no-op once the first target",
     "# has built the tree, then that package folder's CTest tests. Each reserves all 8 threads, so they",
     "# run one at a time and never build in the same folder at once. A *_test.cc edit selects its package; any other edit selects every",
     "# package whose tests compile it, from the #include lines.", "",
     "[project]", 'id = "abseil-cpp"', "",
     "# fastgate 0.1.198 (5c2b3a57) asks for its whole memory budget on a first run, then waits for that",
     "# plus the reserve to be free, which an idle 32 GiB machine never has. 85% of the budget leaves room.",
     "[share]", 'memory = "85%"', "",
     "[defaults]", 'budget = "5m"', "",
     "[group.everything]", 'reaches = ["@default"]', ""]
for p in packages:
    L += [f"[group.from-{p}]", f"selects = {json.dumps(affected[p])}", ""]
L += ["[[rule]]",
      'paths = ["**/*.md", "**/BUILD.bazel", "MODULE.bazel", "ci/**", ".github/**", "**/*.bzl", ".bazelrc",'
      ' "conanfile.py", "create_lts.py", "absl/abseil.podspec.gen.py", "**/*.xcprivacy", "**/*.json",'
      ' ".clang-format", ".gitignore", "AUTHORS", "LICENSE"]',
      "ignore = true", ""]
for p in tested:
    L += ["[[rule]]", f'paths = ["absl/{p}/**/*_test.cc"]', f'owner = "{p}"', ""]
for p in packages:
    L += ["[[rule]]", f'paths = ["absl/{p}/**"]', f'owner = "from-{p}"', ""]
L += ["[[rule]]", 'paths = ["CMakeLists.txt", "CMake/**", "absl/CMakeLists.txt", "absl/copts/**"]',
      'owner = "everything"', ""]
for p in tested:
    L += [f"[target.{p}]", 'runner = "command"', f"command = {json.dumps(['sh', '-c', command(p)])}",
          "junit = true", "threads = 8", 'timeout = "90m"', 'cache-inputs = "declared"', "path-independent = true",
          f'description = "CTest tests under absl/{p}"', ""]
open(out, "w").write("\n".join(L))
print(f"{len(tested)} targets: {' '.join(tested)}")
