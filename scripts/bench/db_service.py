"""The PostgreSQL service of the skill's templates, which gives a test a private database, behind a few words:
`prepare` a server with its data, ask whether it is `ready`, `copy` and `drop` a database, and `end` the server."""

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


def clean_env(project):
    """The environment with a fastgate home of the project's own, and no address of another database."""
    kept = {name: value for name, value in os.environ.items() if name not in PG}
    return dict(kept, FASTGATE_HOME=str(project / "home"))


class Service:
    """The script of the templates, called as the service in templates/resources/database.yaml calls it."""

    copies_like = "copy_%"
    script = ["sh", ".fastgate/scripts/pg.sh"]

    def __init__(self, project, args):
        self.project, self.args = project, args
        self.id = f"parity-{random.getrandbits(48):012x}"
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        self.env = dict(clean_env(project), DB_NAME=self.id, PG_IMAGE=args.image,
                        DATABASE_URL=f"postgres://postgres:test@127.0.0.1:{port}/app")

    def word(self, *words, env=None):
        run([*self.script, *words], env or self.env, self.project)

    def prepare(self):
        self.word("start", "max_connections=200", "max_prepared_transactions=10")
        for schema in SCHEMAS:
            self.word("migrate", "migrations", schema)
        self.word("seed")

    def ready(self):
        self.word("ready")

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
        """Make the copy of this number, and answer its address for each schema."""
        args, env = self.command(number)
        run(args, env, self.project)
        return [f"{self.address(number)}?options=-c%20search_path%3D{schema}" for schema in SCHEMAS]

    def drop(self, number):
        if url := self.address(number):
            self.word("drop", env=dict(self.env, DATABASE_URL=url))

    def server(self):
        """The running container, or nothing."""
        return run(["docker", "ps", "-q", "--no-trunc", "--filter", f"name=^/{self.id}$"]).strip()

    def end(self):
        self.word("remove")
