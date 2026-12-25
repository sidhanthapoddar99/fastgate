#!/usr/bin/env python3
"""Run one instance's benchmark cells in order, through the repo adapters.

Usage: runner.py <plan.json> [--dry-run]      --dry-run takes one sample per cell; it still builds and tests
       runner.py <plan.json> --check          only prove that the plan and its adapters can run, in a second

plan.json is a list of blocks, most important first:
  [{"repo": "ruff", "scenarios": ["cold", "unchanged", ...], "tools": ["nextest", "fastgate"],
    "samples": {"cold": 2}, "scenario_tools": {"four-worktrees": ["nextest", "fastgate"]}}]
"tools" is optional and defaults to the adapter's TOOLS; "samples" overrides the default counts;
"scenario_tools" gives one scenario its own tools, in order. Without it, a cold scenario leaves out
fastgate-nocache when fastgate is there, because a cold run has nothing to reuse and the two match.
  "limit_s": 900 or {"cold": 1200, ...}   seconds before a sample is ended with everything it started and
                       counted as a failure; LIMITS holds the defaults, "setup" and "warm-up" included
  "samples_from": 3    the number of a cell's first sample, 1 by default. A plan that adds samples to a cell of an
                       earlier run needs it: the edit holds the sample's number, and fastgate answers an edit
                       that it has seen before from its pass
  "as_user": true      fastgate runs with the flags a user's run has in every cell, the cold one included,
                       where it then pays for saving its passes; and every edit changes code, because a
                       comment leaves a Go or C test program as it was and so measures nothing
A block may also hold "preflight" (the settings preflight.py checks once the checkouts are ready and
before any run), "canary": {"tool": ..., "max_crates": N}, one cold sample that summarise.py must
accept before the scenarios start, and what summarise.py reads: "expect" and "first_apart". When the
preflight or the canary fails, the runner stops with exit 1 and no "done".

Results go to ~/fastgate-lab/bench/results/<repo>/<scenario>/<tool>/<NN>/, one folder per sample, each with
measure.py's metrics.json plus what measure() here adds. Every sample appends one line to
results/progress.jsonl, so a watcher can follow the run. Set-ups and warm-ups write to results/<repo>/_logs/.
A tool whose set-up fails, or that fails twice in a row, leaves its block; the others go on.
A repo's adapter is repos/<repo>.sh, in projects/ beside this file or in $BENCH_PRIVATE_DIR, which has
the same layout; its configs are in configs/ beside that repos/ folder.
FG_LAB moves the lab folder (default ~/fastgate-lab), for a local trial of the runner itself;
FG_RESULTS moves the results folder alone, so several plans on one machine stay apart.

Scenarios beyond the six standard cells:
  shared-edit-code     a warm run after the adapter's CODE_EDIT line, with {note} replaced by the
                       sample's note, is appended to SHARED: code that changes, not a comment.
  docs-edit            a warm run after one plain line is appended to the adapter's DOCS file, a page no
                       test reads, so a tool that keeps passes by what the tests read runs nothing.
  fresh-worktree-full  a new worktree with no edit, so every tool runs in full, on a machine whose
                       tool checkout has already built the repo at another path.
  two-worktrees        the cell of four worktrees with two of them. Put it after that cell, whose runs would
                       otherwise start beside its builds.
  broken-edit          fastgate tools only. After a warm pass, each of the adapter's BREAKS breaks one file
                       that the tests reach in an indirect way. fastgate runs as an agent does (--changed
                       HEAD), then plainly, then fresh. All must name the same failures (broken.py).
"""

import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from adapter import (PROJECTS, RESULTS, SCRIPTS, adapter_call, adapter_value, is_fastgate,  # noqa: E402
                     project_root, sample_env, tool_dir, tool_home)
import broken  # noqa: E402
from checkouts import cleanup_worktrees, edit_file, git_status, new_worktree, setup_repo  # noqa: E402
import forms  # noqa: E402
import jobs  # noqa: E402
from jobs import LIMITS, MEASURE, limited, limited_adapter, log, measure, run_line, warm_up  # noqa: E402
import preflight  # noqa: E402
import samples  # noqa: E402


class Stop(Exception):
    """The whole run must end: a later sample could not be trusted either."""


def cold_sample(repo, tool, index, scenario="cold"):
    checkout = tool_dir(repo, tool)
    made = limited_adapter(repo, f"make_cold {tool} {shlex.quote(str(checkout))} "
                                 f"{shlex.quote(str(tool_home(repo, tool)))}", "setup", f"make-cold-{tool}", checkout)
    if made:  # a sample that did not start cold is void; the others go on
        log("sample-skipped", repo=repo, scenario=scenario, tool=tool, sample=index, reason=f"make_cold exited {made}")
        return
    jobs.BLOCK.warm.pop(tool, None)
    measure(repo, scenario, tool, index, checkout, run_line(repo, tool, checkout, "cold"))


def turns(scenario, tools):
    """(index, tool) for every sample of a cell. Every other round runs in reverse order, so a machine
    that changes during the cell favours no tool. A tool that was dropped meanwhile gets no more turns."""
    for index in range(jobs.BLOCK.first, jobs.BLOCK.first + jobs.BLOCK.counts[scenario]):
        for tool in tools if index % 2 else reversed(tools):
            if tool not in jobs.BLOCK.dropped:
                yield index, tool


def scenario_cold(repo, tools):
    for index, tool in turns("cold", tools):
        cold_sample(repo, tool, index)


def canary(repo, tool, max_crates):
    """One cold sample, judged before the machine spends hours on the rest."""
    cold_sample(repo, tool, 1, scenario="canary")
    sample = RESULTS / repo / "canary" / tool / "01"
    verdict = subprocess.run([sys.executable, "-I", str(SCRIPTS / "summarise.py"), "--canary", str(sample),
                              "--plan", str(Path(sys.argv[1]).resolve()), "--max-crates", str(max_crates)],
                             text=True, capture_output=True, check=False)
    log("canary", repo=repo, tool=tool, ok=verdict.returncode == 0, report=verdict.stdout + verdict.stderr)
    if verdict.returncode:
        raise Stop("the canary sample was refused")


def scenario_warm(repo, tools, scenario):
    which = {"leaf-edit": "LEAF", "shared-edit": "SHARED", "shared-edit-code": "SHARED",
             "docs-edit": "DOCS"}.get(scenario)
    for tool in tools:
        warm_up(repo, tool, tool_dir(repo, tool), scenario)
    for index, tool in turns(scenario, tools):
        checkout = tool_dir(repo, tool)
        before = git_status(checkout)
        edited = edit_file(repo, checkout, which, f"{scenario} {index:02}",
                           True if scenario == "shared-edit-code" else None) if which else None
        try:
            measure(repo, scenario, tool, index, checkout, run_line(repo, tool, checkout, scenario))
        finally:
            if edited:
                edited.restore()
        after = git_status(checkout)
        if after != before:
            log("tree-changed", repo=repo, tool=tool, scenario=scenario, sample=index, before=before, after=after)


def scenario_broken(repo, tools):
    for tool in filter(is_fastgate, tools):
        checkout, index = tool_dir(repo, tool), 0
        for name in broken.names(repo):
            if warm_up(repo, tool, checkout, "unchanged"):
                log("broken-edit", repo=repo, tool=tool, name=name, state="void", why="the unbroken tree did not pass")
                break
            edited = broken.apply(repo, checkout, name, f"broken {name}")
            try:
                # An ignored file does not make the tree dirty, so an agent's run is then the plain one.
                dirty = adapter_call(repo, "tree_dirty", cwd=checkout, check=False).returncode == 0
                for role in ["broken-edit"] * dirty + ["broken-plain", "truth"]:
                    index += 1
                    measure(repo, "broken-edit", tool, index, checkout, run_line(repo, tool, checkout, role),
                            **{"break": name, "role": role, "break_case": broken.settings(repo, name)["case"]})
            finally:
                edited.restore()
        for verdict in samples.broken_verdicts(RESULTS / repo / "broken-edit" / tool):
            log("broken-edit", repo=repo, tool=tool, **verdict)


def warm_tools(repo, tools, scenario):
    """Give a tool whose last run in this block was no pass of the whole tree one, so that a new worktree
    starts beside a checkout that holds passes, as it does for a user."""
    for tool in tools:
        if jobs.BLOCK.as_user and tool not in jobs.BLOCK.warm:
            warm_up(repo, tool, tool_dir(repo, tool), scenario)


def scenario_fresh(repo, tools, scenario="fresh-worktree", edit=True):
    warm_tools(repo, tools, scenario)
    for index, tool in turns(scenario, tools):
        path = new_worktree(repo, tool, f"{scenario}-{index:02}")
        try:
            edited = edit_file(repo, path, "LEAF", f"{scenario} {index:02}") if edit else None
            measure(repo, scenario, tool, index, path, run_line(repo, tool, path, scenario))
            if edited:
                edited.restore()
        finally:
            cleanup_worktrees(repo, [path], RESULTS / repo / scenario / tool / f"{index:02}")


def scenario_lanes(repo, tools, scenario):
    """Several new worktrees, each with an edit of its own, that all run at once."""
    word = scenario.split("-")[0]
    warm_tools(repo, tools, scenario)
    for index, tool in turns(scenario, tools):
        paths, edits = [], []
        try:
            for lane in range(1, samples.CHECK.LANES[scenario] + 1):
                paths.append(new_worktree(repo, tool, f"{word}-{index:02}-{lane}"))
                edits.append(edit_file(repo, paths[-1], "LEAF", f"{word} worktrees {index:02} lane {lane}"))
            lanes_file = RESULTS / repo / scenario / tool / f"{index:02}.lanes"
            lanes_file.parent.mkdir(parents=True, exist_ok=True)
            lanes_file.unlink(missing_ok=True)      # an earlier try's lines would count as this one's
            # The lanes start together; each writes its own exit code and seconds.
            body = " ".join(
                f"( s=$(date +%s.%N); ( {run_line(repo, tool, p, scenario)} ) > {shlex.quote(str(lanes_file))}-{n}.log 2>&1 && e=0 || e=$?; "
                f"echo \"{n} $e $s $(date +%s.%N)\" >> {shlex.quote(str(lanes_file))} ) &"
                for n, p in enumerate(paths, 1)) + " wait; ! grep -qv ' 0 ' " + shlex.quote(str(lanes_file))
            measure(repo, scenario, tool, index, paths[0], body, disk_checkouts=paths)
            for edited in edits:
                edited.restore()
        finally:
            cleanup_worktrees(repo, paths, RESULTS / repo / scenario / tool / f"{index:02}")


def reference(label):
    """Measure the machine itself, so a slow run can be told from a slow machine. FG_REFERENCE=0 leaves it out."""
    if os.environ.get("FG_REFERENCE") == "0":
        return
    out = RESULTS / "reference" / label
    if out.exists():
        shutil.rmtree(out)
    body = ("openssl speed -seconds 10 sha256 > /dev/null 2>&1; "
            "dd if=/dev/zero of=$HOME/ref.bin bs=1M count=2048 oflag=direct status=none; rm -f $HOME/ref.bin; "
            "python3 -c 'sum(i*i for i in range(30_000_000))'")
    limited(["/usr/bin/python3", str(MEASURE), str(out), "bash", "-c", body], 300)
    log("reference", label=label)


SCENARIOS = {
    "cold": scenario_cold,
    "unchanged": lambda repo, tools: scenario_warm(repo, tools, "unchanged"),
    "leaf-edit": lambda repo, tools: scenario_warm(repo, tools, "leaf-edit"),
    "shared-edit": lambda repo, tools: scenario_warm(repo, tools, "shared-edit"),
    "shared-edit-code": lambda repo, tools: scenario_warm(repo, tools, "shared-edit-code"),
    "docs-edit": lambda repo, tools: scenario_warm(repo, tools, "docs-edit"),
    "fresh-worktree": scenario_fresh,
    "fresh-worktree-full": lambda repo, tools: scenario_fresh(repo, tools, "fresh-worktree-full", edit=False),
    "two-worktrees": lambda repo, tools: scenario_lanes(repo, tools, "two-worktrees"),
    "four-worktrees": lambda repo, tools: scenario_lanes(repo, tools, "four-worktrees"),
    "broken-edit": scenario_broken,
}


def scenario_tools(block, scenario, tools):
    chosen = block.get("scenario_tools", {}).get(scenario)
    if chosen:
        return chosen
    if scenario == "cold" and "fastgate" in tools:
        return [tool for tool in tools if tool != "fastgate-nocache"]
    return tools


def block_tools(block):
    """The block's own tools, and every tool that any of its scenarios names."""
    tools = block.get("tools") or adapter_value(block["repo"], '"${TOOLS[@]}"')
    return tools, list(dict.fromkeys(tools + [t for ts in block.get("scenario_tools", {}).values() for t in ts]))


def plan_faults(plan):
    """What would fail hours later: an unknown repo, scenario or tool, or a config that is not there.
    An unknown own tool is the worst, because an adapter's `case` without a match is a pass in no time."""
    if not isinstance(plan, list) or not plan:
        return ["expected a nonempty runner plan: a JSON list of blocks"]
    faults = []
    for block in plan:
        repo = block["repo"]
        try:
            _, tools = block_tools(block)
            known = adapter_value(repo, '"${TOOLS[@]}" ${MORE_TOOLS[@]+"${MORE_TOOLS[@]}"}')
        except (RuntimeError, subprocess.CalledProcessError) as error:
            faults.append(f"{repo}: its adapter does not load: {error}")
            continue
        for tool in tools:
            if is_fastgate(tool):
                try:
                    name = adapter_call(repo, shlex.join(["config_name", repo, tool]), capture=True).stdout.strip()
                    root = project_root(repo) / "configs"
                    form = forms.current()
                    preflight.layout(root / name, form)
                    if tool.startswith("fastgate-arm-"):
                        if form != "toml":
                            raise ValueError("a profile arm needs a fastgate below 0.9.0")
                        preflight.split_profile((root / "homes" / f"{tool}.toml").read_text())
                except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
                    faults.append(f"{repo}/{tool}: {error}")
            elif tool not in known:
                faults.append(f"{repo}: the adapter names no tool {tool}")
        names = [*block["scenarios"], *block.get("scenario_tools", {}), *block.get("samples", {})]
        faults += [f"{repo}: no scenario {name}" for name in dict.fromkeys(names) if name not in SCENARIOS]
        limits = block.get("limit_s", {})
        faults += [f"{repo}: no limit named {name}" for name in (limits if isinstance(limits, dict) else {}) if name not in LIMITS]
        if "broken-edit" in block["scenarios"] and not broken.names(repo):
            faults.append(f"{repo}: the adapter names no BREAKS for broken-edit")
    return faults


def check_first(block, repo, tools):
    """The block's own stops, after its checkouts are ready and before its first scenario."""
    for tool in tools:
        if is_fastgate(tool) and tool not in jobs.BLOCK.dropped:
            try:
                checkout, home = tool_dir(repo, tool), tool_home(repo, tool)

                def run(cwd, words):
                    setup = shlex.join(["tool_env", tool, str(home)])
                    body = f"{setup} >&2; cd {shlex.quote(str(cwd))}; " + shlex.join(["bench_exec", *words])
                    return adapter_call(repo, body, cwd=checkout, capture=True, env=sample_env(repo, tool)).stdout

                preflight.installed(checkout, home, run, forms.current())
            except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
                raise Stop(f"{repo}/{tool} preflight: {error} {getattr(error, 'stderr', '')}") from error
    if "preflight" in block:
        problems, facts = preflight.check({tool: (tool_dir(repo, tool), tool_home(repo, tool)) for tool in tools},
                                          project_root(repo) / "configs" / "homes", RESULTS / "configs", **block["preflight"])
        log("preflight", repo=repo, ok=not problems, problems=problems, **facts)
        if problems:
            raise Stop("the preflight found problems")
    if "canary" in block:
        canary(repo, **block["canary"])


def run_block(block, dry):
    jobs.BLOCK = jobs.Block(block, dry)
    repo = block["repo"]
    try:
        tools, every = block_tools(block)
        setup_repo(repo, every)
    except Exception as error:  # a broken repo must not stop the others
        log("setup-failed", repo=repo, error=str(error))
        if "preflight" in block:
            raise Stop("the set-up failed") from error
        return
    check_first(block, repo, every)
    for scenario in block["scenarios"]:
        chosen = [tool for tool in scenario_tools(block, scenario, tools) if tool not in jobs.BLOCK.dropped]
        log("scenario", repo=repo, scenario=scenario, tools=chosen, samples=jobs.BLOCK.counts[scenario])
        try:
            SCENARIOS[scenario](repo, chosen)
        except Exception as error:
            log("scenario-failed", repo=repo, scenario=scenario, error=f"{type(error).__name__}: {error}")


def main():
    plan = json.loads(Path(sys.argv[1]).read_text())
    if faults := plan_faults(plan):
        print("the plan cannot run:", *faults, sep="\n  ", file=sys.stderr)
        sys.exit(2)
    if "--check" in sys.argv:
        print(f"the plan can run: {len(plan)} blocks")
        return
    # `systemctl stop` sends SIGTERM. As an exception it lets every `finally` put its edit back.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    dry = "--dry-run" in sys.argv
    if undone := broken.Edit.restore_all():
        log("edits-undone", files=undone)
    try:
        version = subprocess.run(["fastgate", "--version"], text=True, capture_output=True).stdout.strip() or None
    except OSError:
        version = None
    log("start", plan=plan, dry_run=dry, fastgate=version)
    reference("start")
    for block in plan:
        try:
            run_block(block, dry)
        except Stop as stop:
            log("stopped", repo=block["repo"], reason=str(stop))
            sys.exit(1)
    reference("end")
    log("done")


if __name__ == "__main__":
    main()
