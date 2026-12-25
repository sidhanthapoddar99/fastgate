"""The made-up project of db-parity.py, in the form of the fastgate that runs it."""

import json
from pathlib import Path
import shutil

from db_sides import Failed, SCHEMAS, run

SKILL = Path(__file__).resolve().parents[2] / "plugins/fastgate/skills/fastgate"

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

OLD_PROJECT = """[database.d]
image = "{image}"
schemas = ["app_a", "app_b"]
inputs = ["schema.sql", "migrate.sh"]
build-template = ["sh", "migrate.sh"]
settings = ["max_prepared_transactions=10"]
"""

OLD_TARGET = """
[target.{name}]
runner = "command"
{gives}cache-inputs = "never"
per-file = {{ files = ["cases/*.txt"], command = ["sh", "case.sh", "{{file}}"] }}
"""

# DOCKER_HOST: a service sees only the variables of the shell that the project names.
NEW_PROJECT = """min-version: 0.9.0

checks:
  variables:
    keep: [DOCKER_HOST]
"""

NEW_BOUNDARY = """paths: ["**"]

custom:
  {name}:
    type: test
    run: [sh, case.sh, "{{file}}"]
    each: ["cases/*.txt"]
    reuse: false
"""

NEW_SERVICE = """services:
  postgres:
    request: {{ DB_PORT: port, DB_NAME: name }}
    env:
      DATABASE_URL: "postgres://postgres:test@127.0.0.1:{{DB_PORT}}/app"
      PG_IMAGE: {image}
    export: [DATABASE_URL, DB_NAME]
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


def old_form(project, image, name, uses):
    """The config below 0.9.0: the database of the broker, and the recipe as a resource file."""
    write(project / "schema.sql", MIGRATION)
    write(project / "migrate.sh", MIGRATE)
    write(project / "fastgate.toml", OLD_PROJECT.format(image=image))
    gives = {"broker": 'database = "d"\n', "recipe": 'resources = ["orders-db"]\n'}.get(name, "") if uses else ""
    write(project / ".fastgate/boundaries/all.toml", 'paths = ["**"]\n' + OLD_TARGET.format(name=name, gives=gives))
    if name != "recipe":
        return
    script = project / ".fastgate/resources/scripts/postgres.sh"
    script.parent.mkdir(parents=True)
    shutil.copy(SKILL / "recipes/postgres.sh", script)
    if uses:
        write(project / ".fastgate/resources/orders-db.yaml", old_recipe(image))


def old_recipe(image):
    """The skill's recipe file, with this project's migration in the place of its example."""
    text = (SKILL / "recipes/postgres.yaml").read_text()
    step = "[sqlx, migrate, run, --source, migrations]"
    script = "[sh, .fastgate/resources/scripts/postgres.sh, "
    for old, new in ((step, script + "each, sh, migrate.sh]"), ('"migrations/*.sql"', "schema.sql, migrate.sh"),
                     ('"postgres:19.0"', f'"{image}"')):
        if old not in text:
            raise Failed(f"the recipe no longer holds {old}")
        text = text.replace(old, new)
    lines = [line + ("\n    env: { SCHEMAS: \"app_a app_b\" }" if script in line else "") for line in text.splitlines()]
    return "\n".join(lines) + "\n"


def new_form(project, image, name, uses):
    """The config from 0.9.0 on: the skill's script as a service, and a fresh copy for each case."""
    write(project / "migrations/0001_orders.sql", MIGRATION)
    write(project / ".fastgate/fastgate.yaml", NEW_PROJECT)
    boundary = NEW_BOUNDARY.format(name=name)
    if name == "service":
        script = project / ".fastgate/scripts/pg.sh"
        script.parent.mkdir(parents=True)
        shutil.copy(SKILL / "templates/scripts/pg.sh", script)
        migrate = "\n".join(f"      - [sh, .fastgate/scripts/pg.sh, migrate, migrations, {schema}]" for schema in SCHEMAS)
        write(project / ".fastgate/resources/database.yaml", NEW_SERVICE.format(image=json.dumps(image), migrate=migrate))
        boundary += "    resources:\n      - database.postgres: { refresh: each-test }\n" if uses else ""
    write(project / ".fastgate/boundaries/all.yaml", boundary)


FORMS = {"toml": old_form, "yaml": new_form}


def make_project(work, args, form, name, files=True):
    """The project in a folder of its own, with the one check `name` over its case files."""
    project = work / (name if name != "plain" else f"plain-{form}")
    shutil.rmtree(project, ignore_errors=True)
    # Without `files` the folder serves the script alone, and no fastgate run.
    FORMS[form](project, args.image, name, files)
    write(project / "case.sh", 'printf "%s\\n" "${DATABASE_URL:-}" >> seen\nprintf "%s\\n" "${DB_NAME:-}" > server\n')
    write(project / ".gitignore", "/home/\n/copies/\n/prepared/\n/session*\n/seen\n/server\n")
    for number in range(args.copies if files else 1):
        write(project / f"cases/{number:04}.txt", f"{number}\n")
    git = ["git", "-c", "user.name=parity", "-c", "user.email=parity@localhost"]
    run(["git", "init", "-q", "."], cwd=project)
    run([*git, "add", "-A"], cwd=project)
    run([*git, "commit", "-q", "-m", "the project"], cwd=project)
    return project
