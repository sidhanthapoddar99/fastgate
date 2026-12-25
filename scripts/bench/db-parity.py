#!/usr/bin/env python3
"""Compare the ways a test gets a private PostgreSQL database. A fastgate below 0.9.0 has two: the
`[database.<name>]` broker and the PostgreSQL resource recipe. From 0.9.0 on there is one: the script of the
skill's templates, as a service. All serve the same made-up project, answer the same checks and are timed by
the same loop. Docker and the image are needed; nothing outside the work folder is written.

Usage: db-parity.py <work folder> [--fastgate PATH]... [--copies N] [--width W] [--kills K] [--image REF]

Name an older and a new fastgate with two --fastgate to see all three beside each other.

Writes <work folder>/results.json and prints a table. Exit 0: every check passed on every side.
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
from db_sides import Broker, Failed, Recipe, SCHEMAS, SIDES, psql, run, timed
import forms


def into(url, database):
    """The address of another database, with the same login."""
    head, options = url.split("?", 1)
    return f"{head.rsplit('/', 1)[0]}/{database}?{options}"


def isolation(side):
    """Yield (check, None or what went wrong). Two copies live together, as two tests side by side."""
    (one, a, _), (two, b, _) = side.copy(1), side.copy(2)
    server = side.container_for(a)
    urls = a["URLS"].split(" ")
    yield "one address for each schema, each with its own search path", (
        None if len(urls) == len(SCHEMAS) and len({at.split("search_path%3D")[1] for at in urls}) == len(SCHEMAS)
        else f"got {len(urls)}")
    url, other = a["DATABASE_URL"], b["DATABASE_URL"]

    def says(sql, wanted, at=url):
        got = psql(server, sql, at)
        return None if got == wanted else f"wanted {wanted!r}, got {got!r}"

    def refused(at, sql="SELECT 1"):
        try:
            psql(server, sql, at)
        except Failed as error:
            return None if "permission denied" in str(error) or "not currently accepting" in str(error) else str(error)
        return "it was let in"

    yield "rows, extension and index of both schemas", next(filter(None, [
        says("SELECT total(), (SELECT count(*) FROM orders WHERE name OPERATOR(public.%) 'order 7') > 0", "200|t", at)
        for at in urls]), None)
    yield "a test may change what the migration made", says(
        "ALTER TABLE orders ADD note text; DELETE FROM orders WHERE id > 1; CREATE SCHEMA own; SELECT total()", "1")
    yield "another copy sees nothing of it", says("SELECT total()", "200", other)
    templates = psql(server, "SELECT datname FROM pg_database WHERE NOT datallowconn AND datname <> 'template0'")
    seed = templates.splitlines()[0] if templates else "seed"
    yield "a copy's login cannot enter the template", refused(into(url, seed))
    if side.strict:
        yield from own_login(url, b, says, refused)
        psql(server, "BEGIN; LOCK orders; PREPARE TRANSACTION 'left'", url)
    side.drop(one)
    side.drop(two)
    yield "a dropped copy leaves nothing" + ", a prepared transaction included" * side.strict, left(side, server)


def own_login(url, other, says, refused):
    """Yield the checks for a side that gives each copy a login of its own."""
    yield "no schema keeps its shared name", says(
        "SELECT count(*) FROM pg_namespace WHERE nspname IN ('app_a', 'app_b')", "0")
    yield "a copy's login cannot enter another copy", refused(into(url, other["PGDATABASE"]))
    for database in ("postgres", "template1"):
        yield f"a copy's login cannot enter {database}", refused(into(url, database))
    yield "public stays closed beside a template's own schemas", refused(url, "CREATE TABLE public.scratch (id int)")
    yield "a copy's login is no superuser and makes no role or database", says(
        "SELECT rolsuper OR rolcreaterole OR rolcreatedb FROM pg_roles WHERE rolname = current_user", "f")


def left(side, server):
    """What copies left on the server, or None."""
    got = psql(server, f"""SELECT datname FROM pg_database WHERE datname LIKE '{side.copies_like}'
        UNION ALL SELECT rolname FROM pg_roles WHERE rolname LIKE '{side.copies_like}'
        UNION ALL SELECT gid FROM pg_prepared_xacts""")
    return f"left: {got.split()}" if got else None


def recovery(side, typical):
    """Yield (check, None or what went wrong) for copies and servers that die at any moment."""
    server = side.server()
    broken = killed_copies(side, typical)
    time.sleep(1)                       # what a killed client had already asked for may still run
    yield f"{side.args.kills} copies killed at a random moment leave nothing", broken or left(side, server)
    if isinstance(side, Broker):
        side.prepare()
    handle, _, _ = side.copy(6000)
    side.drop(handle)
    yield "the server serves on after them", None

    side.copy(6001)
    run(["docker", "kill", server])
    if isinstance(side, Broker):
        gone(server)
        try:
            side.finish()
        except (Failed, OSError):
            pass
    else:
        yield "a dead server is not ready", dead(side, server)
    side.prepare()
    handle, got, _ = side.copy(6002)
    count = psql(side.container_for(got), "SELECT total()", got["DATABASE_URL"])
    side.drop(handle)
    yield "a killed server is replaced and serves", None if count == "200" else f"total() is {count}"


def killed_copies(side, typical):
    """Kill many calls for a copy, each at a random moment, and clean up after them. What went wrong, or None."""
    chance = random.Random(side.args.seed)
    numbers = range(5000, 5000 + side.args.kills)
    for number in numbers:
        args, env = side.command(number)
        child = subprocess.Popen(args, env=env, cwd=side.project, start_new_session=True,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(chance.uniform(0, 1.1) * typical)
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()
        if not isinstance(side, Broker):    # the core cleans up after each copy at once
            side.recover([number])
    try:
        if isinstance(side, Broker):
            side.recover(numbers)
    except Failed as error:                 # the checks after this one still have an answer
        return str(error)
    return None


def gone(server):
    """Wait for the end of the container. The kill is what is tested, not the moment in which Docker removes it."""
    for _ in range(100):
        if not run(["docker", "ps", "-aq", "--no-trunc", "--filter", f"id={server}"]).strip():
            break
        time.sleep(0.1)


def dead(side, server):
    """Clean up after a dead server. What went wrong, or None."""
    if isinstance(side, Recipe):        # the other one keeps its container, which can say why it died
        gone(server)
    try:
        side.reuse()
        broken = "a dead server is called ready"
    except Failed:
        broken = None
    if isinstance(side, Recipe):
        side.drop(6001)
    side.end()
    return broken


def speed(side):
    """Times in ms. `core` is the broker's own time for a copy, without the start of its command."""
    copies, drops, core = [], [], []

    def cycle(number):
        ms, (handle, _, inner) = timed(lambda: side.copy(number))
        return ms, inner, timed(lambda: side.drop(handle))[0]

    for number in range(100, 100 + side.args.copies):
        ms, inner, dropped = cycle(number)
        copies.append(ms)
        drops.append(dropped)
        core += [inner] if inner is not None else []
    with concurrent.futures.ThreadPoolExecutor(side.args.width) as pool:
        wall, _ = timed(lambda: list(pool.map(cycle, range(2000, 2000 + side.args.copies))))
    row = {"copy": copies, "drop": drops, "wide_per_cycle": [wall / side.args.copies]}
    return row | ({"copy_core": core} if core else {})


def measure(side):
    result = {"checks": {}, "ms": {}}

    def note(checks):
        for check, wrong in checks:
            result["checks"][check] = wrong or "ok"
            print(f"  {'ok  ' if not wrong else 'FAIL'} {side.name}: {check}{': ' + wrong if wrong else ''}", flush=True)

    try:
        result["ms"]["prepare"] = [timed(side.prepare)[0]]
        note(isolation(side))
        side.finish()
        result["ms"]["reuse"] = [timed(side.reuse)[0]]
        result["ms"] |= speed(side)
        note(recovery(side, statistics.median(result["ms"]["copy"]) / 1000))
    except (Failed, OSError, subprocess.TimeoutExpired) as error:
        note([("the side ran to its end", str(error))])
    finally:
        side.end()
    note([("nothing of it still runs", None if not side.server() else "its server runs")])
    return result


def table(results):
    sides = results["sides"]
    rows = [f"{'ms':22}" + "".join(f"{side + ' median':>16}{'p90':>8}" for side in sides)]
    names = dict.fromkeys(name for side in sides.values() for name in side["ms"])

    def cells(values):
        if not values:
            return f"{'-':>16}{'-':>8}"
        ninth = statistics.quantiles(values, n=10)[-1] if len(values) > 1 else values[0]
        return f"{statistics.median(values):16.1f}{ninth:8.1f}"

    for name in names:
        rows.append(f"{name:22}" + "".join(cells(side["ms"].get(name)) for side in sides.values()))
    for name, row in results["runs"].items():
        state = "could not run, see results.json" if "could_not_run" in row else (
            f"first {row['first'][0]:.0f} ms, then median {statistics.median(row['warm']):.0f} ms")
        rows.append(f"run of {results['copies']} files, {name}: {state}")
    return "\n".join(rows)


def programs(asked):
    """Each fastgate to measure, by the form it reads."""
    found = {}
    for name in asked or ["fastgate"]:
        program = shutil.which(name) or sys.exit(f"no {name}")
        form = forms.of(program)
        if form in found:
            sys.exit(f"{found[form]} and {program} have the same sides: measure them in two calls, each in its own folder")
        found[form] = program
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("work", type=Path)
    parser.add_argument("--fastgate", action="append")
    parser.add_argument("--image", default="postgres:19.0-alpine")
    for name, default in (("copies", 100), ("width", 6), ("kills", 40), ("runs", 5), ("seed", 1)):
        parser.add_argument(f"--{name}", type=int, default=default)
    args = parser.parse_args()
    found = programs(args.fastgate)
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    # A home of its own hides the user's Docker context, so its endpoint is passed on.
    os.environ.setdefault("DOCKER_HOST", run(
        ["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"]).strip())

    results = {"versions": [run([program, "--version"]).strip() for program in found.values()], "image": args.image, "copies": args.copies,
               "width": args.width, "seed": args.seed, "host_psql": bool(shutil.which("psql")),
               "machine": os.uname().nodename, "sides": {}, "runs": {}}
    for form, args.fastgate in found.items():
        for kind in SIDES[form]:
            results["sides"][kind.name] = measure(kind(make_project(work, args, form, kind.name, files=False), args))
        results["runs"] |= whole_runs(work, args, form)
    (work / "results.json").write_text(json.dumps(results, indent=1) + "\n")
    print(table(results))
    checks = [wrong for side in results["sides"].values() for wrong in side["checks"].values()]
    if any(wrong != "ok" for wrong in checks):
        return 1
    return 3 if any("could_not_run" in row for row in results["runs"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
