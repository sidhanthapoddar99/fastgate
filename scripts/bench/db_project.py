"""The made-up project of db-parity.py."""

import json
from pathlib import Path
import shutil

from db_service import SCHEMAS, run

SKILL = Path(__file__).resolve().parents[2] / "plugins/fastgate/skills/fastgate"

MIGRATION = """
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;
CREATE TABLE orders (id int PRIMARY KEY, name text);
CREATE INDEX ON orders USING gin (name public.gin_trgm_ops);
INSERT INTO orders SELECT i, 'order ' || i FROM generate_series(1, 200) i;
CREATE FUNCTION total() RETURNS bigint LANGUAGE sql SET search_path FROM CURRENT AS 'SELECT count(*) FROM orders';
"""

# DOCKER_HOST: a service sees only the variables of the shell that the project names.
PROJECT = """min-version: 0.9.0

checks:
  variables:
    keep: [DOCKER_HOST]
"""

BOUNDARY = """paths: ["**"]

custom:
  {name}:
    type: test
    run: [sh, case.sh, "{{file}}"]
    each: ["cases/*.txt"]
    reuse: false
"""

SERVICE = """services:
  postgres:
    request: {{ DB_PORT: port, DB_NAME: name }}
    env:
      DATABASE_URL: "postgres://postgres:test@127.0.0.1:{{DB_PORT}}/app"
      PG_IMAGE: {image}
    export: [DATABASE_URL]
    reads: [migrations/**]
    run:
      - [sh, .fastgate/scripts/pg.sh, start, max_connections=200, max_prepared_transactions=10]
{migrate}
      - [sh, .fastgate/scripts/pg.sh, seed]
    ready: [sh, .fastgate/scripts/pg.sh, ready]
    refresh:
      run:
        - [sh, .fastgate/scripts/pg.sh, copy]
      several: true
      cleanup:
        - [sh, .fastgate/scripts/pg.sh, drop]
    cleanup:
      - [sh, .fastgate/scripts/pg.sh, remove]
"""


def write(file, text):
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(text)


def write_config(project, image, name):
    """The one check `name`. The check `service` gets the skill's script as a service, and a fresh copy for each case."""
    write(project / ".fastgate/fastgate.yaml", PROJECT)
    boundary = BOUNDARY.format(name=name)
    if name == "service":
        script = project / ".fastgate/scripts/pg.sh"
        script.parent.mkdir(parents=True)
        shutil.copy(SKILL / "templates/scripts/pg.sh", script)
        migrate = "\n".join(f"      - [sh, .fastgate/scripts/pg.sh, migrate, migrations, {schema}]" for schema in SCHEMAS)
        write(project / ".fastgate/resources/database.yaml", SERVICE.format(image=json.dumps(image), migrate=migrate))
        boundary += "    resources:\n      - database.postgres: { refresh: each-test }\n"
    write(project / ".fastgate/boundaries/all.yaml", boundary)


def make_project(work, args, name, cases):
    """The project in a folder of its own, with the one check `name` over so many case files."""
    project = work / name
    shutil.rmtree(project, ignore_errors=True)
    write_config(project, args.image, name)
    write(project / "migrations/0001_orders.sql", MIGRATION)
    write(project / "case.sh", 'printf "%s\\n" "${DATABASE_URL:-}" >> seen\n')
    write(project / ".gitignore", "/home/\n/copies/\n/seen\n")
    for number in range(cases):
        write(project / f"cases/{number:04}.txt", f"{number}\n")
    git = ["git", "-c", "user.name=parity", "-c", "user.email=parity@localhost"]
    run(["git", "init", "-q", "."], cwd=project)
    run([*git, "add", "-A"], cwd=project)
    run([*git, "commit", "-q", "-m", "the project"], cwd=project)
    return project
