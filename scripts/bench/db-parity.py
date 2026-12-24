#!/usr/bin/env python3
"""Compare the two ways a test gets a private PostgreSQL database: the `[database.<name>]` broker and
the PostgreSQL resource recipe. Both serve the same made-up project, answer the same checks and are
timed by the same loop. Docker and the image are needed; nothing outside --work is written.

Usage: db-parity.py <work folder> [--fastgate PATH] [--copies N] [--width W] [--kills K] [--image REF]

Writes <work folder>/results.json and prints a table. Exit 0: every check passed on both sides.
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

RECIPES = Path(__file__).resolve().parents[2] / "plugins/fastgate/skills/fastgate/recipes"
SCHEMAS = ["app_a", "app_b"]
PG = ("DATABASE_URL", "PGHOST", "PGPORT", "PGDATABASE", "PGUSER", "PGPASSWORD", "PGOPTIONS")

# Applied once for each schema, with that schema on the search path.
MIGRATION = """
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;
CREATE TABLE orders (id int PRIMARY KEY, name text);
CREATE INDEX ON orders USING gin (name public.gin_trgm_ops);
INSERT INTO orders SELECT i, 'order ' || i FROM generate_series(1, 200) i;
CREATE FUNCTION total() RETURNS bigint LANGUAGE sql SET search_path FROM CURRENT AS 'SELECT count(*) FROM orders';
"""

# The client runs in the server's container, because a benchmark server has no psql. The broker's
# server can be on the machine's own network, where only its label names it. An address with no port
# is the server's own inside its container.
MIGRATE = """set -eu
url=${FASTGATE_DB_URL:-$DATABASE_URL}
port=${url##*127.0.0.1:}; port=${port%%/*}
server=$(docker ps -q --filter "publish=$port")
docker exec -i "${server:-$(docker ps -q --filter "label=fastgate.db.port=$port")}" \\
  psql -Xq -v ON_ERROR_STOP=1 "$(echo "$url" | sed 's/@127.0.0.1:[0-9]*/@127.0.0.1/')" < schema.sql
"""

PROJECT = """[database.d]
image = "{image}"
schemas = ["app_a", "app_b"]
inputs = ["schema.sql", "migrate.sh"]
build-template = ["sh", "migrate.sh"]
settings = ["max_prepared_transactions=10"]
"""

TARGET = """
[target.{name}]
runner = "command"
{gives}cache-inputs = "never"
per-file = {{ files = ["cases/*.txt"], command = ["sh", "case.sh", "{{file}}"] }}
"""


class Failed(Exception):
    """A command that had to work did not."""


def run(args, env=None, cwd=None, timeout=180, **kw):
    out = subprocess.run(args, env=env, cwd=cwd, timeout=timeout, capture_output=True, text=True, **kw)
    if out.returncode:
        raise Failed(f"{' '.join(map(str, args))[:200]}: exit {out.returncode}: {out.stderr[-1500:]}")
    return out.stdout


def psql(container, sql, url=None):
    """The rows of `sql`, as the superuser or signed in with a copy's own address."""
    client = 'exec psql -XAtq -v ON_ERROR_STOP=1 -c "$1" "${2:-postgresql:///postgres?user=${POSTGRES_USER:-postgres}}"'
    if url is not None:
        head, tail = url.split("@127.0.0.1:")
        url = f"{head}@127.0.0.1/{tail.split('/', 1)[1]}"
    return run(["docker", "exec", container, "sh", "-c", client, "sh", sql, url or ""]).strip()


def container_of(port):
    """The container whose server answers on `port`: by the port it publishes, or by the broker's label."""
    found = (run(["docker", "ps", "-q", "--filter", f"{by}={port}"]).strip() for by in ("publish", "label=fastgate.db.port"))
    return next(filter(None, found), "")


class Side:
    """One way to get a copy. `copy` answers (handle, its variables, the core's own ms or None)."""

    def __init__(self, project, args):
        self.project, self.args = project, args
        self.env = dict(os.environ, FASTGATE_HOME=str(project / "home"))
        for name in PG:
            self.env.pop(name, None)


class Broker(Side):
    name, copies_like = "broker", "fgc_%"
    session = None
    container = ""

    def fastgate(self, *args, env=None, timeout=180):
        return run([self.args.fastgate, *args], env or self.env, self.project, timeout)

    def prepare(self):
        """A session is what holds the server and its template, and what its copies belong to."""
        # A session does not queue. A busy machine refuses it for a moment, an idle one never does.
        for _ in range(60):
            try:
                return self.open_session()
            except Failed as error:
                if "FG8004" not in str(error):
                    raise
                time.sleep(1)
        raise Failed("no room for a session in a minute")

    def open_session(self):
        told = self.project / "session"
        told.unlink(missing_ok=True)
        script = 'printf %s "$FASTGATE_DB_RUN_FILE" > session.part && mv session.part session && read -r _'
        self.log = open(self.project / "session.log", "w+")
        self.session = subprocess.Popen(
            [self.args.fastgate, "db", "session", "d", "--test-threads", str(self.args.width),
             "--connections-per-case", "16", "--handout-timings", "--", "sh", "-c", script],
            env=self.env, cwd=self.project, stdin=subprocess.PIPE, stdout=self.log, stderr=self.log)
        while not told.exists():
            if self.session.poll() is not None:
                raise Failed(f"the session ended: {(self.project / 'session.log').read_text()[-1500:]}")
            time.sleep(0.002)
        self.run_file = told.read_text()

    reuse = prepare

    def finish(self):
        """The end of the run: what its copies left goes with it. The server stays."""
        if self.session:
            self.session.stdin.close()
            self.session.wait(120)
            self.log.close()
            self.session = None

    def command(self, _):
        return [self.args.fastgate, "db", "copy", "--json"], dict(self.env, FASTGATE_DB_RUN_FILE=self.run_file)

    def copy(self, number):
        args, env = self.command(number)
        doc = json.loads(run(args, env, self.project))["copy"]
        timing = Path(self.run_file).with_suffix("") / "handout-timings" / f"{doc['name']}.copy.json"
        return doc["name"], {**doc["env"], "URLS": " ".join(doc["urls"])}, json.loads(timing.read_text())["copy_ms"]

    def drop(self, name):
        self.fastgate("db", "drop", name, env=dict(self.env, FASTGATE_DB_RUN_FILE=self.run_file))

    def recover(self, _):
        """After killed copies: the run ends, and the collector gets what it could not drop."""
        self.finish()
        self.fastgate("db", "gc")

    def server(self):
        """The running container that this side's home started, by the label of its home."""
        found = [line.split()[0] for line in self.fastgate("db", "status").splitlines()
                 if line.strip().startswith("fastgate-pg-")]
        if found:
            named = run(["docker", "ps", "-aq", "--no-trunc", "--filter", f"name=^/{found[0]}$"]).strip()
            self.container = named or self.container
        if not self.container:
            return ""
        return run(["docker", "ps", "-q", "--no-trunc", "--filter", f"id={self.container}"]).strip()

    def end(self):
        self.finish()
        if self.server():
            run(["docker", "rm", "-f", "-v", self.container])


class Recipe(Side):
    name, copies_like = "recipe", "copy_%"

    def __init__(self, project, args):
        super().__init__(project, args)
        self.id = f"parity-{random.getrandbits(48):012x}"
        self.shared = project / "prepared"
        self.env.update(SCHEMAS=" ".join(SCHEMAS), FASTGATE_PREPARED=str(self.shared))

    def step(self, id, *args):
        folder = self.project / "copies" / id
        folder.mkdir(parents=True, exist_ok=True)
        env = dict(self.env, FASTGATE_ID=id, FASTGATE_DIR=str(folder), FASTGATE_ENV=str(folder / "env"))
        if id != self.id:
            env["FASTGATE_COPY"] = "0"
        return ["sh", ".fastgate/resources/scripts/postgres.sh", *args], env

    def verb(self, id, *args):
        command, env = self.step(id, *args)
        run(command, env, self.project)

    def prepare(self):
        self.shared.mkdir(exist_ok=True)
        image = run(["docker", "image", "inspect", "--format", "{{.Id}}", self.args.image]).strip()
        self.verb(self.id, "server", image, "-c", "max_connections=200", "-c", "max_prepared_transactions=10")
        self.verb(self.id, "each", "sh", "migrate.sh")
        self.verb(self.id, "seal")

    def reuse(self):
        self.verb(self.id, "ready")

    def finish(self):
        pass

    def command(self, number):
        return self.step(f"{self.id}-{number}", "copy", "URLS={urls}")

    def copy(self, number):
        args, env = self.command(number)
        run(args, env, self.project)
        lines = Path(env["FASTGATE_ENV"]).read_text().splitlines()
        return number, dict(line.split("=", 1) for line in lines), None

    def drop(self, number):
        self.verb(f"{self.id}-{number}", "drop")

    def recover(self, numbers):
        for number in numbers:
            self.drop(number)

    def server(self):
        return run(["docker", "ps", "-q", "--filter", f"label=fastgate.resource={self.id}"]).strip()

    def end(self):
        self.verb(self.id, "release")


def into(url, database):
    """The address of another database, with the same login."""
    head, options = url.split("?", 1)
    return f"{head.rsplit('/', 1)[0]}/{database}?{options}"


def isolation(side):
    """Yield (check, None or what went wrong). Two copies live together, as two tests side by side."""
    (one, a, _), (two, b, _) = side.copy(1), side.copy(2)
    server = container_of(a["PGPORT"])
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
    yield "no schema keeps its shared name", says(
        "SELECT count(*) FROM pg_namespace WHERE nspname IN ('app_a', 'app_b')", "0")
    yield "a copy's login cannot enter another copy", refused(into(url, b["PGDATABASE"]))
    templates = psql(server, "SELECT datname FROM pg_database WHERE NOT datallowconn AND datname <> 'template0'")
    seed = templates.splitlines()[0] if templates else "seed"
    yield "a copy's login cannot enter the template", refused(into(url, seed))
    for database in ("postgres", "template1"):
        yield f"a copy's login cannot enter {database}", refused(into(url, database))
    yield "public stays closed beside a template's own schemas", refused(url, "CREATE TABLE public.scratch (id int)")
    yield "a copy's login is no superuser and makes no role or database", says(
        "SELECT rolsuper OR rolcreaterole OR rolcreatedb FROM pg_roles WHERE rolname = current_user", "f")
    psql(server, "BEGIN; LOCK orders; PREPARE TRANSACTION 'left'", url)
    side.drop(one)
    side.drop(two)
    yield "a dropped copy leaves nothing, a prepared transaction included", left(side, server)


def left(side, server):
    """What copies left on the server, or None."""
    got = psql(server, f"""SELECT datname FROM pg_database WHERE datname LIKE '{side.copies_like}'
        UNION ALL SELECT rolname FROM pg_roles WHERE rolname LIKE '{side.copies_like}'
        UNION ALL SELECT gid FROM pg_prepared_xacts""")
    return f"left: {got.split()}" if got else None


def recovery(side, typical):
    """Yield (check, None or what went wrong) for copies and servers that die at any moment."""
    server = side.server()
    chance = random.Random(side.args.seed)
    numbers = range(5000, 5000 + side.args.kills)
    broken = None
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
        if isinstance(side, Recipe):    # the core cleans each copy up at once, by its known ID
            side.recover([number])
    if isinstance(side, Broker):
        try:
            side.recover(numbers)
        except Failed as error:         # the checks after this one still have an answer
            broken = str(error)
    time.sleep(1)                       # what a killed client had already asked for may still run
    broken = broken or left(side, server)
    yield f"{side.args.kills} copies killed at a random moment leave nothing", broken
    if isinstance(side, Broker):
        side.prepare()
    handle, _, _ = side.copy(6000)
    side.drop(handle)
    yield "the server serves on after them", None

    side.copy(6001)
    run(["docker", "kill", server])
    # The kill is what is tested, not the moment in which Docker still removes the container.
    for _ in range(100):
        if not run(["docker", "ps", "-aq", "--no-trunc", "--filter", f"id={server}"]).strip():
            break
        time.sleep(0.1)
    if isinstance(side, Recipe):
        try:
            side.reuse()
            broken = "a dead server is called ready"
        except Failed:
            broken = None
        yield "a dead server is not ready", broken
        side.drop(6001)
        side.end()
    else:
        try:
            side.finish()
        except (Failed, OSError):
            pass
    side.prepare()
    handle, got, _ = side.copy(6002)
    count = psql(container_of(got["PGPORT"]), "SELECT total()", got["DATABASE_URL"])
    side.drop(handle)
    yield "a killed server is replaced and serves", None if count == "200" else f"total() is {count}"


def timed(work):
    start = time.perf_counter()
    got = work()
    return (time.perf_counter() - start) * 1000, got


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


def whole_runs(work, args):
    """`fastgate run` over one small command per file, on no database, on the broker and on the recipe.
    The difference from the first is what the database costs a run, with fastgate's own share in it."""
    rows = {}
    for name in ("plain", "broker", "recipe"):
        project = make_project(work, args, name)
        broker = Broker(project, args)

        def once():
            out = subprocess.run([args.fastgate, "run", name, "--json"], env=broker.env, cwd=project,
                                 capture_output=True, text=True, timeout=600)
            return out.returncode, out.stdout[-3000:] + out.stderr[-1000:]
        times = []
        try:
            for _ in range(args.runs + 1):
                ms, (code, said) = timed(once)
                if code:
                    raise Failed(said)
                times.append(ms)
            seen = (project / "seen").read_text().splitlines()
            wanted = args.copies * (args.runs + 1)
            if len(seen) != wanted or (name != "plain" and len(set(seen)) != wanted) or (name == "plain") != (set(seen) == {""}):
                raise Failed(f"{len(seen)} cases ran with {len(set(seen))} databases, and {wanted} should have run")
            rows[name] = {"first": times[:1], "warm": times[1:]}
        except (Failed, subprocess.TimeoutExpired) as error:
            rows[name] = {"could_not_run": str(error)}
        finally:
            broker.end()
            # The recipe's server outlives the run that started it. The helper's private file names it.
            for state in (project / "home").rglob("server"):
                if state.is_file() and "\n" in (held := state.read_text()):
                    subprocess.run(["docker", "rm", "-f", "-v", held.split("\n")[0]], capture_output=True)
    return rows


def make_project(work, args, name, files=True):
    """The made-up project, with the one target `name` over its case files."""
    project = work / name
    shutil.rmtree(project, ignore_errors=True)
    (project / ".fastgate/boundaries").mkdir(parents=True)
    (project / "cases").mkdir()
    if name == "recipe":
        scripts = project / ".fastgate/resources/scripts"
        scripts.mkdir(parents=True)
        shutil.copy(RECIPES / "postgres.sh", scripts)
    (project / "schema.sql").write_text(MIGRATION)
    (project / "migrate.sh").write_text(MIGRATE)
    (project / "case.sh").write_text('printf "%s\\n" "${DATABASE_URL:-}" >> seen\n')
    (project / ".gitignore").write_text("/home/\n/copies/\n/prepared/\n/session*\n/seen\n")
    (project / "fastgate.toml").write_text(PROJECT.format(image=args.image))
    for number in range(args.copies if files else 1):
        (project / f"cases/{number:04}.txt").write_text(f"{number}\n")
    gives = {"broker": 'database = "d"\n', "recipe": 'resources = ["orders-db"]\n'}.get(name, "")
    if name == "recipe" and files:
        text = (RECIPES / "postgres.yaml").read_text()
        step = "[sqlx, migrate, run, --source, migrations]"
        script = "[sh, .fastgate/resources/scripts/postgres.sh, "
        for old, new in ((step, script + "each, sh, migrate.sh]"), ('"migrations/*.sql"', "schema.sql, migrate.sh"),
                         ('"postgres:19.0"', f'"{args.image}"')):
            if old not in text:
                raise Failed(f"the recipe no longer holds {old}")
            text = text.replace(old, new)
        lines = [line + ("\n    env: { SCHEMAS: \"app_a app_b\" }" if script in line else "")
                 for line in text.splitlines()]
        (project / ".fastgate/resources/orders-db.yaml").write_text("\n".join(lines) + "\n")
    (project / ".fastgate/boundaries/all.toml").write_text('paths = ["**"]\n' + TARGET.format(name=name, gives=gives if files else ""))
    git = ["git", "-c", "user.name=parity", "-c", "user.email=parity@localhost"]
    run(["git", "init", "-q", "."], cwd=project)
    run([*git, "add", "-A"], cwd=project)
    run([*git, "commit", "-q", "-m", "the project"], cwd=project)
    return project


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
    rows = [f"{'ms':22}{'broker median':>15}{'p90':>8}{'recipe median':>15}{'p90':>8}"]
    names = dict.fromkeys(name for side in results["sides"].values() for name in side["ms"])

    def cells(values):
        if not values:
            return f"{'-':>15}{'-':>8}"
        ninth = statistics.quantiles(values, n=10)[-1] if len(values) > 1 else values[0]
        return f"{statistics.median(values):15.1f}{ninth:8.1f}"

    for name in names:
        rows.append(f"{name:22}" + "".join(cells(results["sides"][side]["ms"].get(name)) for side in ("broker", "recipe")))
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
               "machine": os.uname().nodename, "sides": {}}
    for kind in (Broker, Recipe):
        results["sides"][kind.name] = measure(kind(make_project(work, args, kind.name, files=False), args))
    results["runs"] = whole_runs(work, args)
    (work / "results.json").write_text(json.dumps(results, indent=1) + "\n")
    print(table(results))
    checks = [wrong for side in results["sides"].values() for wrong in side["checks"].values()]
    if any(wrong != "ok" for wrong in checks):
        return 1
    return 3 if any("could_not_run" in row for row in results["runs"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
