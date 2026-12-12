#!/usr/bin/env python3
"""Run one instance's benchmark cells in order, through the repo adapters.

Usage: runner.py <plan.json> [--dry-run]

plan.json is a list of blocks, most important first:
  [{"repo": "ruff", "scenarios": ["cold", "unchanged", ...], "tools": ["nextest", "fastgate"],
    "samples": {"cold": 2}, "scenario_tools": {"four-worktrees": ["nextest", "fastgate"]}}]
"tools" is optional and defaults to the adapter's TOOLS; "samples" overrides the default counts;
"scenario_tools" gives one scenario its own tools, in order. Without it, a cold scenario leaves out
fastgate-nocache when fastgate is there, because a cold run has nothing to reuse and the two match. Results go to
~/fastgate-lab/bench/results/<repo>/<scenario>/<tool>/<NN>/, one folder per sample,
each with measure.py's metrics.json plus disk_kept_* from the adapter. Every sample
appends one line to results/progress.jsonl, so a watcher can follow the run.
A block may also hold "preflight" (the settings preflight.py checks once the checkouts are ready and
before any run), "canary": {"tool": ..., "max_crates": N}, one cold sample that summarise.py must
accept before the scenarios start, and what summarise.py reads: "expect" and "first_apart". When the
preflight or the canary fails, the runner stops with exit 1 and no "done".
A repo's adapter is repos/<repo>.sh, in projects/ beside this file or in $BENCH_PRIVATE_DIR, which has
the same layout; its configs are in configs/ beside that repos/ folder.
FG_LAB moves the lab folder (default ~/fastgate-lab), for a local trial of the runner itself;
FG_RESULTS moves the results folder alone, so several plans on one machine stay apart.

Scenarios beyond the six standard cells:
  shared-edit-code     a warm run after the adapter's CODE_EDIT line, with {note} replaced by the
                       sample's note, is appended to SHARED: code that changes, not a comment.
  fresh-worktree-full  a new worktree with no edit, so every tool runs in full, on a machine whose
                       tool checkout has already built the repo at another path.
"""

import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import time

LAB = Path(os.environ.get("FG_LAB") or Path.home() / "fastgate-lab")
SCRIPTS = Path(__file__).resolve().parent
RESULTS = Path(os.environ.get("FG_RESULTS") or LAB / "bench" / "results")
MEASURE = SCRIPTS / "measure.py"
PROJECTS = SCRIPTS / "projects"
PRIVATE = os.environ.get("BENCH_PRIVATE_DIR")
SCOPE = ["systemd-run", "--user", "--scope", "--quiet", "-p", "IOAccounting=yes",
         "-p", "MemoryAccounting=yes", "-p", "CPUAccounting=yes"]
SAMPLES = {"cold": 3, "unchanged": 5, "leaf-edit": 5, "shared-edit": 5, "shared-edit-code": 5,
           "fresh-worktree": 3, "fresh-worktree-full": 3, "four-worktrees": 3}
BATCH_MEMORY = "28G"
DRY = "--dry-run" in sys.argv
if DRY:
    SAMPLES = {name: 1 for name in SAMPLES}


def log(event, **fields):
    RESULTS.mkdir(parents=True, exist_ok=True)
    line = {"t": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "event": event, **fields}
    with (RESULTS / "progress.jsonl").open("a") as out:
        out.write(json.dumps(line) + "\n")
    print(json.dumps(line), flush=True)


class Stop(Exception):
    """The whole run must end: a later sample could not be trusted either."""


def sample_env(repo, tool):
    """The one environment of a tool's warm-up and timed runs. A Rust pass key holds all of it, so a
    variable that only one of the two sets makes every stored pass miss."""
    return dict(os.environ, LC_ALL="C", BENCH_REPO=repo, BENCH_TOOL=tool)


def project_root(repo):
    """The folder whose repos/ holds the repo's adapter. Two adapters of one name are an error,
    because picking one would hide which project ran."""
    roots = [PROJECTS] + ([Path(PRIVATE)] if PRIVATE else [])
    found = [root for root in roots if (root / "repos" / f"{repo}.sh").is_file()]
    if len(found) != 1:
        raise RuntimeError(f"{repo}: {len(found)} adapters in {', '.join(map(str, roots))}, not one")
    return found[0]


def with_adapter(repo, body):
    """Bash text that loads the repo's adapter, then runs `body`."""
    root = project_root(repo)
    return (f"set -euo pipefail; export CONFIGS={shlex.quote(str(root / 'configs'))}; "
            f"BENCH_COMMON={shlex.quote(str(PROJECTS / 'repos' / '_common.sh'))}; "
            f"source {shlex.quote(str(root / 'repos' / (repo + '.sh')))}; {body}")


def adapter_call(repo, body, cwd=None, check=True, capture=False, env=None):
    """Run Bash with the repo's adapter sourced. `body` is Bash text."""
    return subprocess.run(["bash", "-c", with_adapter(repo, body)], cwd=cwd, check=check, text=True, env=env,
                          capture_output=capture)


def adapter_value(repo, expression):
    return adapter_call(repo, f"printf '%s\\n' {expression}", capture=True).stdout.split("\n")[:-1]


def tool_dir(repo, tool):
    return LAB / "tools" / repo / tool


def tool_home(repo, tool):
    return LAB / "home" / repo / tool


def run_line(repo, tool, checkout, cell, full=False):
    """The Bash that runs one tool once in one checkout. `cell` is the scenario, which picks the
    reuse flag (_common.sh). `full` asks the adapter, when it selects by change, to run
    everything this once, as a warm seed needs."""
    home = tool_home(repo, tool)
    seed = "if declare -F want_full_run >/dev/null; then want_full_run; fi; " if full else ""
    return (f"CELL={shlex.quote(cell)}; export FASTGATE_HOME={shlex.quote(str(home / 'fastgate'))}; "
            f"tool_env {tool} {shlex.quote(str(home))}; {seed}cd {shlex.quote(str(checkout))}; "
            f"run_tool {tool} {shlex.quote(str(checkout))}")


def setup_repo(repo, tools):
    src = LAB / "src" / repo
    url, commit = adapter_value(repo, '"$URL" "$COMMIT"')
    if not src.exists():
        if url.startswith("local:"):
            raise RuntimeError(f"{repo}: the local source {src} is missing")
        subprocess.run(["git", "clone", "--filter=blob:none", url, str(src)], check=True)
    subprocess.run(["git", "-C", str(src), "checkout", "--detach", commit], check=True)
    subprocess.run(["git", "-C", str(src), "worktree", "prune"], check=True)
    for tool in tools:
        checkout = tool_dir(repo, tool)
        tool_home(repo, tool).mkdir(parents=True, exist_ok=True)
        if not checkout.exists():
            checkout.parent.mkdir(parents=True, exist_ok=True)
            adapter_call(repo, f"if declare -F tool_checkout >/dev/null; then "
                               f"tool_checkout {tool} {shlex.quote(str(src))} {shlex.quote(str(checkout))}; "
                               f"else git -C {shlex.quote(str(src))} worktree add --detach "
                               f"{shlex.quote(str(checkout))} {commit}; fi")
        started = time.monotonic()
        adapter_call(repo, f"tool_env {tool} {shlex.quote(str(tool_home(repo, tool)))}; "
                           f"repo_setup {shlex.quote(str(checkout))} {tool}", cwd=checkout)
        log("setup", repo=repo, tool=tool, seconds=round(time.monotonic() - started, 1))


def git_status(checkout):
    return subprocess.run(["git", "-C", str(checkout), "status", "--porcelain"],
                          check=True, text=True, capture_output=True).stdout


def append_comment(repo, checkout, which, note):
    rel, comment = adapter_value(repo, f'"${which}" "$COMMENT"')
    path = Path(checkout) / rel
    original = path.read_bytes()
    suffix = b"" if original.endswith(b"\n") else b"\n"
    path.write_bytes(original + suffix + f"{comment} fastgate benchmark {note}\n".encode())
    return path, original


def append_code(repo, checkout, note):
    """Append the adapter's CODE_EDIT line to SHARED: a code change, so the build output changes."""
    rel, line = adapter_value(repo, '"$SHARED" "${CODE_EDIT:?the adapter sets no CODE_EDIT}"')
    if "{note}" not in line:
        raise RuntimeError(f"{repo}: CODE_EDIT has no {{note}}, so every sample would build the same code")
    path = Path(checkout) / rel
    original = path.read_bytes()
    suffix = b"" if original.endswith(b"\n") else b"\n"
    path.write_bytes(original + suffix + line.replace("{note}", f"fastgate benchmark {note}").encode() + b"\n")
    return path, original


def disk_kept(repo, tool, checkout):
    paths = adapter_call(repo, f"disk_paths {tool} {shlex.quote(str(checkout))} "
                               f"{shlex.quote(str(tool_home(repo, tool)))}",
                         capture=True).stdout.split()
    existing = [p for p in paths if Path(p).exists()]
    if not existing:
        return {}
    out = subprocess.run(["du", "-sb", "--", *existing], text=True, capture_output=True).stdout
    return {path: int(size) for size, path in (line.split("\t", 1) for line in out.splitlines())}


def after_sample(repo, tool, checkout):
    """The adapter's optional clean-up after every run, such as leftover test containers."""
    adapter_call(repo, f"if declare -F after_sample >/dev/null; then "
                       f"after_sample {tool} {shlex.quote(str(checkout))}; fi", check=False)


def fastgate_reports(text):
    """Every JSON report fastgate printed with --json, in order."""
    decoder, reports, at = json.JSONDecoder(), [], 0
    while (at := text.find('{\n  "schema_version"', at)) >= 0:
        try:
            report, end = decoder.raw_decode(text, at)
        except ValueError:
            at += 1
            continue
        reports.append(report)
        at = end
    return reports


def keep_fastgate_run(out):
    """Copy each fastgate run's own folder (its report and target logs) beside the sample. The
    four-worktree lanes print their reports into NN.lanes-<k>.log beside the sample folder."""
    logs = [out / "stdout.log", *sorted(out.parent.glob(f"{out.name}.lanes-*.log"))]
    text = "".join(log.read_text(errors="replace") for log in logs if log.exists())
    for report in fastgate_reports(text):
        run_dir = report.get("run_dir")
        if run_dir and Path(run_dir).is_dir():
            shutil.copytree(run_dir, out / "fastgate-run" / Path(run_dir).name, dirs_exist_ok=True)


def measure(repo, scenario, tool, index, checkout, bash_body, disk_checkouts=None):
    out = RESULTS / repo / scenario / tool / f"{index:02}"
    if out.exists():
        shutil.move(str(out), str(out) + f".void-{int(time.time())}")
    out.parent.mkdir(parents=True, exist_ok=True)
    command = ["bash", "-c", with_adapter(repo, bash_body)]
    if scenario == "four-worktrees":
        command = ["systemd-run", "--user", "--scope", "--quiet", "-p", f"MemoryMax={BATCH_MEMORY}",
                   "-p", "MemorySwapMax=0", *command]
    sampled = out.parent / f"{index:02}.sampler"
    shutil.rmtree(sampled, ignore_errors=True)
    sampler = subprocess.Popen(["/usr/bin/python3", str(SCRIPTS / "sampler.py"), str(sampled)])
    started = time.monotonic()
    result = subprocess.run([*SCOPE, "/usr/bin/python3", str(MEASURE), str(out), *command],
                            cwd=checkout, env=sample_env(repo, tool), check=False)
    sampler.terminate()
    sampler.wait()
    after_sample(repo, tool, checkout)
    out.mkdir(parents=True, exist_ok=True)
    if (sampled / "samples.csv").exists():
        shutil.move(str(sampled / "samples.csv"), str(out / "samples.csv"))
    shutil.rmtree(sampled, ignore_errors=True)
    if tool.startswith("fastgate"):
        keep_fastgate_run(out)
    metrics_path = out / "metrics.json"
    try:
        metrics = json.loads(metrics_path.read_text()) if metrics_path.exists() else None
    except ValueError:  # measure.py could not finish it, e.g. a full disk: the sample still counts
        metrics = None
        log("metrics-unreadable", repo=repo, scenario=scenario, tool=tool, sample=index)
    if metrics is not None:
        sizes = {}
        for place in disk_checkouts or [checkout]:
            sizes.update(disk_kept(repo, tool, place))
        metrics.update(disk_kept_paths=sizes, disk_kept_bytes=sum(sizes.values()),
                       repo=repo, scenario=scenario, tool=tool, sample=index,
                       instance=os.environ.get("FG_INSTANCE", "unknown"))
        metrics_path.write_text(json.dumps(metrics, indent=2) + "\n")
    log("sample", repo=repo, scenario=scenario, tool=tool, sample=index, exit=result.returncode,
        seconds=round(time.monotonic() - started, 1))
    return result.returncode


def warm_up(repo, tool, checkout, label):
    started = time.monotonic()
    # An adapter may prepare a tool's tree first, untimed (abseil-cpp: fastgate cannot finish
    # the first build itself, so CMake builds the tree and fastgate's warm runs start from it).
    adapter_call(repo, f"tool_env {tool} {shlex.quote(str(tool_home(repo, tool)))}; "
                       f"if declare -F before_warm >/dev/null; then "
                       f"before_warm {tool} {shlex.quote(str(checkout))}; fi", cwd=checkout, check=False,
                 env=sample_env(repo, tool))
    result = adapter_call(repo, run_line(repo, tool, checkout, label, full=True) + " > /dev/null 2>&1",
                          cwd=checkout, check=False, env=sample_env(repo, tool))
    after_sample(repo, tool, checkout)
    log("warm-up", repo=repo, tool=tool, before=label, exit=result.returncode,
        seconds=round(time.monotonic() - started, 1))


def new_worktree(repo, tool, name):
    path = LAB / "wt" / repo / tool / name
    path.parent.mkdir(parents=True, exist_ok=True)
    source = tool_dir(repo, tool)
    if path.exists():  # left by an earlier, interrupted run
        cleanup_worktrees(repo, [path])
        shutil.rmtree(path, ignore_errors=True)
        subprocess.run(["git", "-C", str(source), "worktree", "prune"], check=False)
    adapter_call(repo, f"if declare -F worktree_create >/dev/null; then "
                       f"worktree_create {shlex.quote(str(source))} {shlex.quote(str(path))}; "
                       f"else git -C {shlex.quote(str(source))} worktree add --detach "
                       f"{shlex.quote(str(path))} HEAD; fi; "
                       f"tool_env {tool} {shlex.quote(str(tool_home(repo, tool)))}; "
                       f"worktree_setup {shlex.quote(str(path))} {tool}")
    return path


def cold_sample(repo, tool, index, scenario="cold"):
    checkout = tool_dir(repo, tool)
    made = adapter_call(repo, f"make_cold {tool} {shlex.quote(str(checkout))} "
                              f"{shlex.quote(str(tool_home(repo, tool)))}",
                        cwd=checkout, check=False)
    if made.returncode:  # a sample that did not start cold is void; the others go on
        log("sample-skipped", repo=repo, scenario=scenario, tool=tool, sample=index,
            reason=f"make_cold exited {made.returncode}")
        return
    measure(repo, scenario, tool, index, checkout, run_line(repo, tool, checkout, "cold"))


def scenario_cold(repo, tools):
    for index in range(1, SAMPLES["cold"] + 1):
        for tool in tools:
            cold_sample(repo, tool, index)


def canary(repo, tool, max_crates):
    """One cold sample, judged before the machine spends hours on the rest."""
    cold_sample(repo, tool, 1, scenario="canary")
    sample = RESULTS / repo / "canary" / tool / "01"
    judged = subprocess.run([sys.executable, "-I", str(SCRIPTS / "summarise.py"), "--canary", str(sample),
                             "--plan", str(Path(sys.argv[1]).resolve()), "--max-crates", str(max_crates)], text=True, capture_output=True, check=False)
    log("canary", repo=repo, tool=tool, ok=judged.returncode == 0, report=judged.stdout + judged.stderr)
    if judged.returncode:
        raise Stop("the canary sample was refused")


def scenario_warm(repo, tools, scenario):
    which = {"leaf-edit": "LEAF", "shared-edit": "SHARED"}.get(scenario)
    for tool in tools:
        warm_up(repo, tool, tool_dir(repo, tool), scenario)
    for index in range(1, SAMPLES[scenario] + 1):
        for tool in tools:
            checkout = tool_dir(repo, tool)
            before = git_status(checkout)
            note = f"{scenario} {index:02}"
            if scenario == "shared-edit-code":
                edited = append_code(repo, checkout, note)
            else:
                edited = append_comment(repo, checkout, which, note) if which else None
            try:
                measure(repo, scenario, tool, index, checkout, run_line(repo, tool, checkout, scenario))
            finally:
                if edited:
                    edited[0].write_bytes(edited[1])
            after = git_status(checkout)
            if after != before:
                log("tree-changed", repo=repo, tool=tool, scenario=scenario, sample=index,
                    before=before, after=after)


def cleanup_worktrees(repo, paths):
    """Free a finished sample's worktrees: the adapter's worktree_cleanup when it has one
    (ns-default stops containers, abseil-cpp stops Bazel), else `git worktree remove`. Kept
    worktrees once filled a 300 GB disk: each holds a whole target folder."""
    for path in paths:
        adapter_call(repo, f"if declare -F worktree_cleanup >/dev/null; then "
                           f"worktree_cleanup {shlex.quote(str(path))}; "
                           f"elif [[ -e {shlex.quote(str(path))} ]]; then "
                           f"main=$(git -C {shlex.quote(str(path))} rev-parse --path-format=absolute --git-common-dir); "
                           f"git -C \"${{main%/.git}}\" worktree remove --force {shlex.quote(str(path))}; fi",
                     check=False)


def scenario_fresh(repo, tools):
    for index in range(1, SAMPLES["fresh-worktree"] + 1):
        for tool in tools:
            path = new_worktree(repo, tool, f"fresh-{index:02}")
            append_comment(repo, path, "LEAF", f"fresh worktree {index:02}")
            measure(repo, "fresh-worktree", tool, index, path,
                    run_line(repo, tool, path, "fresh-worktree"))
            cleanup_worktrees(repo, [path])


def scenario_fresh_full(repo, tools):
    for index in range(1, SAMPLES["fresh-worktree-full"] + 1):
        for tool in tools:
            path = new_worktree(repo, tool, f"fresh-full-{index:02}")
            measure(repo, "fresh-worktree-full", tool, index, path,
                    run_line(repo, tool, path, "fresh-worktree-full"))
            cleanup_worktrees(repo, [path])


def scenario_four(repo, tools):
    for index in range(1, SAMPLES["four-worktrees"] + 1):
        for tool in tools:
            paths = []
            for lane in range(1, 5):
                path = new_worktree(repo, tool, f"four-{index:02}-{lane}")
                append_comment(repo, path, "LEAF", f"four worktrees {index:02} lane {lane}")
                paths.append(path)
            lanes_file = RESULTS / repo / "four-worktrees" / tool / f"{index:02}.lanes"
            lanes_file.parent.mkdir(parents=True, exist_ok=True)
            # Four lanes start together; each writes its own exit code and seconds.
            body = " ".join(
                f"( s=$(date +%s.%N); ( {run_line(repo, tool, p, 'four-worktrees')} ) > {shlex.quote(str(lanes_file))}-{n}.log 2>&1 && e=0 || e=$?; "
                f"echo \"{n} $e $s $(date +%s.%N)\" >> {shlex.quote(str(lanes_file))} ) &"
                for n, p in enumerate(paths, 1)) + " wait; ! grep -qv ' 0 ' " + shlex.quote(str(lanes_file))
            measure(repo, "four-worktrees", tool, index, paths[0], body, disk_checkouts=paths)
            cleanup_worktrees(repo, paths)


def reference(label):
    out = RESULTS / "reference" / label
    if out.exists():
        shutil.rmtree(out)
    body = ("openssl speed -seconds 10 sha256 > /dev/null 2>&1; "
            "dd if=/dev/zero of=$HOME/ref.bin bs=1M count=2048 oflag=direct status=none; rm -f $HOME/ref.bin; "
            "python3 -c 'sum(i*i for i in range(30_000_000))'")
    subprocess.run([*SCOPE, "/usr/bin/python3", str(MEASURE), str(out), "bash", "-c", body], check=False)
    log("reference", label=label)


SCENARIOS = {
    "cold": scenario_cold,
    "unchanged": lambda repo, tools: scenario_warm(repo, tools, "unchanged"),
    "leaf-edit": lambda repo, tools: scenario_warm(repo, tools, "leaf-edit"),
    "shared-edit": lambda repo, tools: scenario_warm(repo, tools, "shared-edit"),
    "shared-edit-code": lambda repo, tools: scenario_warm(repo, tools, "shared-edit-code"),
    "fresh-worktree": scenario_fresh,
    "fresh-worktree-full": scenario_fresh_full,
    "four-worktrees": scenario_four,
}


def scenario_tools(block, scenario, tools):
    chosen = block.get("scenario_tools", {}).get(scenario)
    if chosen:
        return chosen
    if scenario == "cold" and "fastgate" in tools:
        return [tool for tool in tools if tool != "fastgate-nocache"]
    return tools


def check_first(block, repo, tools):
    """The block's own stops, after its checkouts are ready and before its first scenario."""
    if "preflight" in block:
        import preflight  # only a plan that asks for it needs the module
        problems, facts = preflight.check({tool: (tool_dir(repo, tool), tool_home(repo, tool)) for tool in tools},
                                          project_root(repo) / "configs" / "homes", RESULTS / "configs", **block["preflight"])
        log("preflight", repo=repo, ok=not problems, problems=problems, **facts)
        if problems:
            raise Stop("the preflight found problems")
    if "canary" in block:
        canary(repo, **block["canary"])


def main():
    plan = json.loads(Path(sys.argv[1]).read_text())
    try:
        version = subprocess.run(["fastgate", "--version"], text=True, capture_output=True).stdout.strip() or None
    except OSError:
        version = None
    log("start", plan=plan, dry_run=DRY, fastgate=version)
    reference("start")
    for block in plan:
        repo = block["repo"]
        tools = block.get("tools") or adapter_value(repo, '"${TOOLS[@]}"')
        every = list(dict.fromkeys(tools + [t for ts in block.get("scenario_tools", {}).values() for t in ts]))
        try:
            setup_repo(repo, every)
        except Exception as error:  # a broken repo must not stop the others
            log("setup-failed", repo=repo, error=str(error))
            if "preflight" in block:
                sys.exit(1)
            continue
        try:
            check_first(block, repo, every)
        except Stop as stop:
            log("stopped", repo=repo, reason=str(stop))
            sys.exit(1)
        default_samples = dict(SAMPLES)
        if not DRY:
            SAMPLES.update(block.get("samples", {}))
        for scenario in block["scenarios"]:
            chosen = scenario_tools(block, scenario, tools)
            log("scenario", repo=repo, scenario=scenario, tools=chosen, samples=SAMPLES[scenario])
            try:
                SCENARIOS[scenario](repo, chosen)
            except Exception as error:
                log("scenario-failed", repo=repo, scenario=scenario, error=str(error))
        SAMPLES.clear()
        SAMPLES.update(default_samples)
    reference("end")
    log("done")


if __name__ == "__main__":
    main()
