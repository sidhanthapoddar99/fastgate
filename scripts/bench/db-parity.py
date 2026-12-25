#!/usr/bin/env python3
"""Check and time the private PostgreSQL database that the script of the skill's templates gives each test: on its
own, called as a service calls it, and in whole runs of fastgate over a made-up project. Docker and the image are
needed; nothing outside the work folder is written.

Usage: db-parity.py <work folder> [--fastgate PATH] [--copies N] [--width W] [--kills K] [--image REF]

Writes <work folder>/results.json and prints a table. Exit 0: every check passed.
Exit 1: a check failed. Exit 3: every check that ran passed, and some could not run.
A time counts only from an idle benchmark server; anywhere else it is a diagnostic.
"""

import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import random
import shutil
import signal
import statistics
import subprocess
import sys
import time

from db_project import make_project
from db_runs import whole_runs
from db_service import Failed, Service, psql, run, timed


def into(url, database):
    """The address of another database, with the same login."""
    head, options = url.split("?", 1)
    return f"{head.rsplit('/', 1)[0]}/{database}?{options}"


def isolation(service):
    """Yield (check, None or what went wrong). Two copies live together, as two tests side by side."""
    urls, (other, _) = service.copy(1), service.copy(2)
    server, url = service.server(), urls[0]

    def says(sql, wanted, at=url):
        got = psql(server, sql, at)
        return None if got == wanted else f"wanted {wanted!r}, got {got!r}"

    yield "rows, extension and index of both schemas", next(filter(None, [
        says("SELECT total(), (SELECT count(*) FROM orders WHERE name OPERATOR(public.%) 'order 7') > 0", "200|t", at)
        for at in urls]), None)
    yield "a test may change what the migration made", says(
        "ALTER TABLE orders ADD note text; DELETE FROM orders WHERE id > 1; CREATE SCHEMA own; SELECT total()", "1")
    yield "another copy sees nothing of it", says("SELECT total()", "200", other)
    yield "a copy's login cannot enter the template", closed_template(server, url)
    psql(server, "BEGIN; LOCK orders; PREPARE TRANSACTION 'left'", url)
    service.drop(1)
    service.drop(2)
    yield "a dropped copy leaves nothing, a prepared transaction included", left(service, server)


def closed_template(server, url):
    """What a copy's login gets from the database that every copy is made from: None when it is not let in."""
    templates = psql(server, "SELECT datname FROM pg_database WHERE NOT datallowconn AND datname <> 'template0'")
    if not templates:
        return "no template is closed"
    try:
        psql(server, "SELECT 1", into(url, templates.splitlines()[0]))
    except Failed as error:
        return None if "not currently accepting" in str(error) else str(error)
    return "it was let in"


def left(service, server):
    """What copies left on the server, or None."""
    got = psql(server, f"""SELECT datname FROM pg_database WHERE datname LIKE '{service.copies_like}'
        UNION ALL SELECT rolname FROM pg_roles WHERE rolname LIKE '{service.copies_like}'
        UNION ALL SELECT gid FROM pg_prepared_xacts""")
    return f"left: {got.split()}" if got else None


def recovery(service, typical):
    """Yield (check, None or what went wrong) for copies and servers that die at any moment."""
    server = service.server()
    kill_copies(service, typical)
    time.sleep(1)                       # what a killed client had already asked for may still run
    yield f"{service.args.kills} copies killed at a random moment leave nothing", left(service, server)
    service.copy(6000)
    service.drop(6000)
    yield "the server serves on after them", None

    service.copy(6001)
    run(["docker", "kill", server])
    yield "a dead server is not ready", dead(service)
    service.prepare()
    url, *_ = service.copy(6002)
    count = psql(service.server(), "SELECT total()", url)
    service.drop(6002)
    yield "a killed server is replaced and serves", None if count == "200" else f"total() is {count}"


def kill_copies(service, typical):
    """Kill many calls for a copy, each at a random moment, and clean up after each one, as fastgate does."""
    chance = random.Random(service.args.seed)
    for number in range(5000, 5000 + service.args.kills):
        args, env = service.command(number)
        child = subprocess.Popen(args, env=env, cwd=service.project, start_new_session=True,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(chance.uniform(0, 1.1) * typical)
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()
        service.drop(number)


def dead(service):
    """Clean up after a dead server, whose container stays to say why it died. What went wrong, or None."""
    try:
        service.ready()
        broken = "a dead server is called ready"
    except Failed:
        broken = None
    service.drop(6001)                  # the copy went with its server
    service.end()
    return broken


def speed(service):
    """Times in ms, of one copy after another and of `width` at once."""
    copies, drops = [], []

    def cycle(number):
        return timed(lambda: service.copy(number))[0], timed(lambda: service.drop(number))[0]

    for number in range(100, 100 + service.args.copies):
        made, dropped = cycle(number)
        copies.append(made)
        drops.append(dropped)
    with concurrent.futures.ThreadPoolExecutor(service.args.width) as pool:
        wall, _ = timed(lambda: list(pool.map(cycle, range(2000, 2000 + service.args.copies))))
    return {"copy": copies, "drop": drops, "wide_per_cycle": [wall / service.args.copies]}


def measure(service):
    checks, ms = {}, {}

    def note(found):
        for check, wrong in found:
            checks[check] = wrong or "ok"
            print(f"  {'ok  ' if not wrong else 'FAIL'} {check}{': ' + wrong if wrong else ''}", flush=True)

    try:
        ms["prepare"] = [timed(service.prepare)[0]]
        note(isolation(service))
        ms["ready"] = [timed(service.ready)[0]]
        ms |= speed(service)
        note(recovery(service, statistics.median(ms["copy"]) / 1000))
    except (Failed, OSError, subprocess.TimeoutExpired) as error:
        note([("the checks ran to their end", str(error))])
    finally:
        service.end()
    note([("nothing of it still runs", None if not service.server() else "its server runs")])
    return {"checks": checks, "ms": ms}


def table(results):
    rows = [f"{'ms':22}{'median':>16}{'p90':>8}"]
    for name, values in results["ms"].items():
        ninth = statistics.quantiles(values, n=10)[-1] if len(values) > 1 else values[0]
        rows.append(f"{name:22}{statistics.median(values):16.1f}{ninth:8.1f}")
    for name, row in results["runs"].items():
        state = "could not run, see results.json" if "could_not_run" in row else (
            f"first {row['first'][0]:.0f} ms, then median {statistics.median(row['warm']):.0f} ms")
        rows.append(f"run of {results['copies']} files, {name}: {state}")
    return "\n".join(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("work", type=Path)
    parser.add_argument("--fastgate", default="fastgate")
    parser.add_argument("--image", default="postgres:19.0-alpine")
    for name, default in (("copies", 100), ("width", 6), ("kills", 40), ("runs", 5), ("seed", 1)):
        parser.add_argument(f"--{name}", type=int, default=default)
    args = parser.parse_args()
    args.fastgate = shutil.which(args.fastgate) or sys.exit(f"no {args.fastgate}")
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    # A home of its own hides the user's Docker context, so its endpoint is passed on.
    os.environ.setdefault("DOCKER_HOST", run(
        ["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"]).strip())

    results = {"version": run([args.fastgate, "--version"]).strip(), "image": args.image, "copies": args.copies,
               "width": args.width, "seed": args.seed, "host_psql": bool(shutil.which("psql")),
               "machine": os.uname().nodename}
    results |= measure(Service(make_project(work, args, "service", cases=1), args))
    results["runs"] = whole_runs(work, args)
    (work / "results.json").write_text(json.dumps(results, indent=1) + "\n")
    print(table(results))
    if any(wrong != "ok" for wrong in results["checks"].values()):
        return 1
    return 3 if any("could_not_run" in row for row in results["runs"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
