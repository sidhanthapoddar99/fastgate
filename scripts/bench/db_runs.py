"""Whole runs of fastgate over the made-up project of db-parity.py."""

import subprocess

from db_project import make_project
from db_service import Failed, clean_env, run, timed


def whole_runs(work, args):
    """`fastgate run` over one small command per file, on no database and on the service.
    The difference between the two is what the database costs a run, with fastgate's own share in it."""
    rows = {}
    for name in ("plain", "service"):
        project = make_project(work, args, name, args.copies)
        env = clean_env(project)
        try:
            rows[name] = whole_run(project, args, env, name)
        except (Failed, subprocess.TimeoutExpired) as error:
            rows[name] = {"could_not_run": str(error)}
        finally:    # the servers that outlive the run that started them
            run([args.fastgate, "resources", "gc"], env, project)
    return rows


def whole_run(project, args, env, name):
    """The times of the first run and of the ones after it, when every case of each had a database of its own."""
    times = []
    for _ in range(args.runs + 1):
        ms, out = timed(lambda: subprocess.run([args.fastgate, "run", f"all.{name}", "--json"], env=env, cwd=project,
                                               capture_output=True, text=True, timeout=600))
        if out.returncode:
            raise Failed(out.stdout[-3000:] + out.stderr[-1000:])
        times.append(ms)
    seen = (project / "seen").read_text().splitlines()
    wanted = args.copies * (args.runs + 1)
    plain = name == "plain"
    if len(seen) != wanted or (not plain and len(set(seen)) != wanted) or plain != (set(seen) == {""}):
        raise Failed(f"{len(seen)} cases ran with {len(set(seen))} databases, and {wanted} should have run")
    return {"first": times[:1], "warm": times[1:]}
