"""Whole runs of fastgate over the made-up project of db-parity.py."""

import subprocess

from db_project import make_project
from db_sides import Broker, Failed, Side, SIDES, timed


def whole_runs(work, args, form):
    """`fastgate run` over one small command per file, on no database and on each side of this form.
    The difference from the first is what the database costs a run, with fastgate's own share in it."""
    rows = {}
    for name in ("plain", *(kind.name for kind in SIDES[form])):
        project = make_project(work, args, form, name)
        env = Side(project, args).env
        try:
            rows[project.name] = whole_run(project, args, env, name)
        except (Failed, subprocess.TimeoutExpired) as error:
            rows[project.name] = {"could_not_run": str(error)}
        finally:
            stop_servers(project, args, form)
    return rows


def whole_run(project, args, env, name):
    """The times of the first run and of the ones after it, when every case of each had a database of its own."""
    times = []
    for _ in range(args.runs + 1):
        ms, out = timed(lambda: subprocess.run([args.fastgate, "run", name, "--json"], env=env, cwd=project,
                                               capture_output=True, text=True, timeout=600))
        if out.returncode:
            raise Failed(out.stdout[-3000:] + out.stderr[-1000:])
        times.append(ms)
    seen = (project / "seen").read_text().splitlines()
    wanted = args.copies * (args.runs + 1)
    if len(seen) != wanted or (name != "plain" and len(set(seen)) != wanted) or (name == "plain") != (set(seen) == {""}):
        raise Failed(f"{len(seen)} cases ran with {len(set(seen))} databases, and {wanted} should have run")
    return {"first": times[:1], "warm": times[1:]}


def stop_servers(project, args, form):
    """End the servers that outlive the run that started them."""
    if form == "toml":
        Broker(project, args).end()
        # The helper's private file names the server of the recipe.
        held = [state.read_text() for state in (project / "home").rglob("server") if state.is_file()]
        names = [text.split("\n")[0] for text in held if "\n" in text]
    else:
        told = project / "server"       # written by the cases
        names = told.read_text().split() if told.exists() else []
    for name in names:
        subprocess.run(["docker", "rm", "-f", "-v", name], capture_output=True)
