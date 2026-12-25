"""The ways a test gets a private PostgreSQL database, each behind the same few words: `prepare` a server
with its data, `copy` and `drop` a database, `finish` a run and `end` the server."""

import json
import os
from pathlib import Path
import random
import socket
import subprocess
import time

PG = ("DATABASE_URL", "PGHOST", "PGPORT", "PGDATABASE", "PGUSER", "PGPASSWORD", "PGOPTIONS")
SCHEMAS = ["app_a", "app_b"]


class Failed(Exception):
    """A command that had to work did not."""


def run(args, env=None, cwd=None, timeout=180, **kw):
    out = subprocess.run(args, env=env, cwd=cwd, timeout=timeout, capture_output=True, text=True, **kw)
    if out.returncode:
        raise Failed(f"{' '.join(map(str, args))[:200]}: exit {out.returncode}: {out.stderr[-1500:]}")
    return out.stdout


def timed(work):
    start = time.perf_counter()
    got = work()
    return (time.perf_counter() - start) * 1000, got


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

    # Each copy has a login of its own, which can enter no other database, and its end also ends a transaction that a
    # test prepared and left.
    strict = True

    def __init__(self, project, args):
        self.project, self.args = project, args
        self.env = dict(os.environ, FASTGATE_HOME=str(project / "home"))
        for name in PG:
            self.env.pop(name, None)

    def container_for(self, variables):
        """The container of the server that these variables of a copy name."""
        return container_of(variables["PGPORT"])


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


class Service(Side):
    """The script of the skill's templates, called as the service in templates/resources/database.yaml calls it."""

    name, copies_like, strict = "service", "copy_%", False
    script = ["sh", ".fastgate/scripts/pg.sh"]

    def __init__(self, project, args):
        super().__init__(project, args)
        self.id = f"parity-{random.getrandbits(48):012x}"
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        self.env.update(DB_NAME=self.id, PG_IMAGE=args.image,
                        DATABASE_URL=f"postgres://postgres:test@127.0.0.1:{port}/app")

    def word(self, *words, env=None):
        run([*self.script, *words], env or self.env, self.project)

    def prepare(self):
        self.word("start", "max_connections=200", "max_prepared_transactions=10")
        for schema in SCHEMAS:
            self.word("migrate", "migrations", schema)
        self.word("seed")

    def reuse(self):
        self.word("ready")

    def finish(self):
        pass

    def told(self, number):
        """The file in which the script names the copy of this call. fastgate asks for one or more copies in one call."""
        return self.project / "copies" / str(number)

    def command(self, number):
        told = self.told(number)
        told.parent.mkdir(exist_ok=True)
        return [*self.script, "copy"], dict(self.env, FASTGATE_ENV=str(told), FASTGATE_COPIES="1")

    def address(self, number):
        """The copy's address, or None when the call ended before it named one."""
        told = Path(f"{self.told(number)}.1")
        lines = told.read_text().splitlines() if told.exists() else []
        return next((line.split("=", 1)[1] for line in lines if line.startswith("DATABASE_URL=")), None)

    def copy(self, number):
        args, env = self.command(number)
        run(args, env, self.project)
        url = self.address(number)
        urls = [f"{url}?options=-c%20search_path%3D{schema}" for schema in SCHEMAS]
        return number, {"DATABASE_URL": urls[0], "PGDATABASE": url.rsplit("/", 1)[1], "URLS": " ".join(urls)}, None

    def drop(self, number):
        if url := self.address(number):
            self.word("drop", env=dict(self.env, DATABASE_URL=url))

    def recover(self, numbers):
        for number in numbers:
            self.drop(number)

    def container_for(self, _):
        return self.server()

    def server(self):
        return run(["docker", "ps", "-q", "--no-trunc", "--filter", f"name=^/{self.id}$"]).strip()

    def end(self):
        self.word("remove")


# The sides that a fastgate has, by the form of config it reads.
SIDES = {"toml": (Broker, Recipe), "yaml": (Service,)}
