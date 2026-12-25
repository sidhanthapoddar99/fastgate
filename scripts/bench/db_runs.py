"""Whole runs of fastgate over the made-up project of db-parity.py."""

import subprocess

from db_project import make_project
from db_sides import Broker, Failed, Side, SIDES, run, timed


def whole_runs(work, args, form):
    """`fastgate run` over one small command per file, on no database and on each side of this form.
    The difference from the first is what the database costs a run, with fastgate's own share in it."""
    rows = {}
    for name in ("plain", *(kind.name for kind in SIDES[form])):
        project = make_project(work, args, form, name)
        env = Side(project, args).env
        try:
            check = name if form == "toml" else f"all.{name}"     # with its boundary, from 0.9.0 on
            rows[project.name] = whole_run(project, args, env, check)
        except (Failed, subprocess.TimeoutExpired) as error:
            rows[project.name] = {"could_not_run": str(error)}
        finally:
            stop_servers(project, args, form)
    return rows


def whole_run(project, args, env, check):
    """The times of the first run and of the ones after it, when every case of each had a database of its own."""
    times = []
    for _ in range(args.runs + 1):
        ms, out = timed(lambda: subprocess.run([args.fastgate, "run", check, "--json"], env=env, cwd=project,
                                               capture_output=True, text=True, timeout=600))
        if out.returncode:
            raise Failed(out.stdout[-3000:] + out.stderr[-1000:])
        times.append(ms)
    seen = (project / "seen").read_text().splitlines()
    wanted = args.copies * (args.runs + 1)
    plain = check.endswith("plain")
    if len(seen) != wanted or (not plain and len(set(seen)) != wanted) or plain != (set(seen) == {""}):
        raise Failed(f"{len(seen)} cases ran with {len(set(seen))} databases, and {wanted} should have run")
    return {"first": times[:1], "warm": times[1:]}


def stop_servers(project, args, form):
    """End the servers that outlive the run that started them."""
    if form == "toml":
        Broker(project, args).end()
    else:
        run([args.fastgate, "resources", "gc"], Side(project, args).env, project)
