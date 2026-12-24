"""Read one sample's folder: fastgate's reports in it, and the verdicts of a broken-edit cell."""

import importlib.util
import json
from pathlib import Path
import sys

import broken


def load_check_sample():
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("check_sample", Path(__file__).resolve().parent / "check-sample.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CHECK = load_check_sample()


def fastgate_reports(sample):
    """Every report of a sample. Worktrees that run at once print theirs into NN.lanes-<k>.log beside it."""
    logs = [sample / "stdout.log", *sorted(sample.parent.glob(f"{sample.name}.lanes-*.log"))]
    return CHECK.reports("".join(CHECK.read(log) for log in logs))


def samples_of(folder):
    """The numbered samples of one cell and tool, without the .void- ones that were run again."""
    return sorted(folder.glob("[0-9][0-9]"))


def broken_verdicts(folder):
    """One verdict per user run of a broken-edit cell: what it failed against what the fresh run failed."""
    groups = {}
    for sample in samples_of(folder):
        metrics = json.loads(CHECK.read(sample / "metrics.json") or "{}")
        if "break" in metrics:
            found = fastgate_reports(sample)
            groups.setdefault(metrics["break"], {})[metrics["role"]] = (
                found[0] if len(found) == 1 else None, metrics.get("exit"), metrics.get("wall_s"), metrics.get("break_case"))
    out = []
    for name, roles in groups.items():
        fresh, fresh_exit, _, case = roles.get("truth", (None, None, None, None))
        for role, (user, user_exit, wall, _) in roles.items():
            if role != "truth":
                out.append({"name": name, "role": role, "wall_s": wall, "exit": user_exit, "fresh_exit": fresh_exit,
                            **broken.judge(user, user_exit, fresh, fresh_exit, case)})
        if set(roles) == {"truth"}:
            out.append({"name": name, "role": "-", "state": "void", "why": "no user run", "missed": [], "extra": [],
                        "wall_s": None, "exit": None, "fresh_exit": fresh_exit})
    return out
