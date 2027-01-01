# Worked examples

Open this page when a project needs more than one template shows. Each section is one project: its tree, every config file in full, the traps, and what each change runs. Copy the closest one and change the names and paths. The first line of each block names its file.

- § A monorepo of three languages
- § Generated code that the tests read
- § Databases
- § Compose, and tests that start their own containers
- § Your own commands in the gate

## A monorepo of three languages

```text
Cargo.toml, Cargo.lock, rust-toolchain.toml   a Cargo workspace with members = ["crates/*"]
crates/core/, crates/server/                  Rust; server's test `api` also reads crates/core/fixtures/
services/ml/                                  Python with uv: pyproject.toml, uv.lock, .venv/
apps/web/                                     TypeScript tested with Vitest: package.json, bun.lock, tsconfig.json
schema/api.json                               the API that all three read
.mise.toml                                    pins node, python and uv
docs/, README.md, .github/                    read by no test
```

```yaml
# .fastgate/fastgate.yaml
min-version: 0.9.0
```

```yaml
# .fastgate/boundaries/schema.yaml
# Files that every part reads. An edit here runs all three, and an edit in crates/ does not reach
# apps/web/, because `uses` points one way.
paths: [schema/**]
```

```yaml
# .fastgate/boundaries/backend.yaml
paths: [Cargo.toml, Cargo.lock, rust-toolchain.toml, crates/**]
uses: [schema]
language: rust
```

```yaml
# .fastgate/boundaries/ml.yaml
paths: [services/ml/**]
uses: [schema]
language: python
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [apps/web/**]
uses: [schema]
language: typescript
test:
  unit:
    reads: [services/ml/openapi.json]   # its tests compare with this file of another part
```

| A change to | Runs |
|---|---|
| `schema/api.json` | all of `backend`, `ml` and `web` |
| `crates/core/src/lib.rs` | lint of the workspace, and the tests of `core` and the crates built from it |
| `services/ml/openapi.json` | `ml`, and `web.unit` |
| `.github/workflows/ci.yml` | nothing |
| `.mise.toml` | everything, because every check counts the tool pins of the main folder |

Traps:

- One boundary for the whole Cargo workspace, and not one for each crate. fastgate asks Cargo which crates a change reaches.
- A group with `programs`, `only` or `except` runs whole when one of its files changes. So keep `unit` free of them, and put the special tests in a second group. `packages`, `env`, `root` and `wrap` keep per-package narrowing.

## Generated code that the tests read

`proto/*.proto` describes the API. `scripts/gen.sh` writes Python and TypeScript code from it into folders that Git ignores. A pytest service and a Vitest client import it.

```yaml
# .fastgate/fastgate.yaml
min-version: 0.9.0
```

```yaml
# .fastgate/recipes/clients.yaml
# Two blocks, so that a change to the TypeScript template leaves the Python code alone.
blocks:
  python:
    run: [sh, scripts/gen.sh, python]
    reads: [proto/**, templates/python/**]
    writes: [services/api/src/api/gen/**]
  web:
    run: [sh, scripts/gen.sh, web]
    reads: [proto/**, templates/web/**]
    writes: [web/src/gen/**]
```

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: python
recipes: [clients.python]           # for every group of tests
typecheck:
  recipes: [clients.python]         # the type check names its own
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript
recipes: [clients.web]
typecheck:
  recipes: [clients.web]
```

Traps:

- An edit to `proto/` runs both blocks, and then the checks of both parts. When a block writes the same content again, nothing behind it runs.
- `scripts/gen.sh` counts by itself, because the command names it. What it opens beyond that stands in `reads`; a forgotten file is not caught automatically, so an edit to it leaves the old result standing.
- A generator that writes a date into its file makes everything behind it run each time it runs.

## Databases

A Rust workspace whose store tests need PostgreSQL, a Python worker tested with pytest, and SQL checks that run one by one. All use one server, from this skill's `templates/scripts/pg.sh`, which stands in `.fastgate/scripts/`.

```yaml
# .fastgate/fastgate.yaml
min-version: 0.9.0
```

```yaml
# .fastgate/resources/database.yaml
services:
  postgres:
    request: { DB_PORT: port, DB_NAME: name }
    env:
      DATABASE_URL: "postgres://postgres:test@127.0.0.1:{DB_PORT}/app"
      ADMIN_URL: "{DATABASE_URL}"
      PG_COPY_CONNECTIONS: "10"
    export: [DATABASE_URL, ADMIN_URL]
    reads: [migrations/**, seed/**]
    run:
      - [sh, .fastgate/scripts/pg.sh, start, max_connections=420]
      - [sh, .fastgate/scripts/pg.sh, migrate, migrations]
      - [sh, .fastgate/scripts/pg.sh, seed, seed/base.sql]
    ready: [sh, .fastgate/scripts/pg.sh, ready]
    refresh:
      run:
        - [sh, .fastgate/scripts/pg.sh, copy]
      several: true
      cleanup:
        - [sh, .fastgate/scripts/pg.sh, drop]
    at-once: 40
    cleanup:
      - [sh, .fastgate/scripts/pg.sh, remove]
```

```yaml
# .fastgate/boundaries/backend.yaml
paths: [Cargo.toml, Cargo.lock, rust-toolchain.toml, crates/**]
language: rust
test:
  unit: {}                          # the tests without #[ignore]
  database:                         # a copy for each test
    packages: [store]
    ignored: only
    resources:
      - database.postgres: { refresh: each-test }
```

```yaml
# .fastgate/boundaries/worker.yaml
paths: [worker/**]
language: python
test:
  unit:                             # pytest runs many tests in one program, so a fixture makes the
    resources: [database.postgres]  # databases: create database x template start_data owner tests
    env: { DATABASE_URL: "{ADMIN_URL}" }
```

```yaml
# .fastgate/boundaries/sql.yaml
paths: [migrations/**, seed/**, checks/**]
custom:
  rules:
    type: test
    run: [sh, checks/run.sh, "{file}"]
    each: ["checks/*.sql"]          # one run, and one copy, for each file
    reads: []
    resources:
      - database.postgres: { refresh: each-test }
```

Traps:

- An edit to a migration starts another server, makes its data once, and runs every group that uses it. A worktree without the edit goes on with the old one.
- 40 tests with 10 connections each need 400, and PostgreSQL keeps some for itself.
- Without `refresh`, two groups see each other's rows. The fixture of `worker` avoids that with a database for each test.

## Compose, and tests that start their own containers

An API tested with pytest needs Redis from a Compose file, and a second suite starts its own Kafka with Testcontainers.

```yaml
# .fastgate/fastgate.yaml
min-version: 0.9.0
```

```yaml
# .fastgate/resources/stack.yaml
services:
  redis:
    request: { STACK: name, CACHE_PORT: port }
    env:
      COMPOSE_DISABLE_ENV_FILE: "1"
      REDIS_URL: "redis://127.0.0.1:{CACHE_PORT}/0"
    export: [REDIS_URL]
    reads: [compose.test.yaml]
    run:
      - [docker, compose, -p, "{STACK}", -f, compose.test.yaml, up, --detach, --wait]
    refresh:
      - [docker, compose, -p, "{STACK}", -f, compose.test.yaml, exec, -T, cache, redis-cli, flushall]
    cleanup:
      - [docker, compose, -p, "{STACK}", -f, compose.test.yaml, down, --volumes, --timeout, "0"]
```

```yaml
# .fastgate/boundaries/api.yaml
paths: [app/**, tests/**, pyproject.toml, uv.lock]
language: python
test:
  unit:
    files: [tests/unit]
    resources:
      - stack.redis: { refresh: true }
  kafka:
    files: [tests/kafka]
    container-images: ["confluentinc/cp-kafka:8.1.0"]
    split: false                    # one process, so one container
    case-limit: 2m
```

`compose.test.yaml` stands in this skill's `templates/`.

Traps:

- Without `-p "{STACK}"` two worktrees share one stack, and one run ends it under the other.
- The tests of `kafka` start their container themselves, so fastgate sees no image. `container-images` names it, and the pass ends when another image stands behind the name.

## Your own commands in the gate

A TypeScript project with ESLint in place of Oxlint, shell scripts, and a check of the licences.

```yaml
# .fastgate/fastgate.yaml
min-version: 0.9.0
```

```yaml
# .fastgate/languages/typescript.yaml
tools:
  test: vitest
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [src/**, tests/**, package.json, bun.lock, tsconfig.json, eslint.config.js]
language: typescript                # the project has no Oxlint, so its lint is the ESLint below
custom:
  eslint:
    type: lint
    run: [node_modules/.bin/eslint, --max-warnings=0, src, tests]
    reads: []                       # nothing besides this boundary's files
  licences:
    description: Every package has a licence that we may use
    type: check                     # runs after the tests
    run: [node, scripts/licences.js]
    reads: [scripts/licences.json]
```

```yaml
# .fastgate/boundaries/scripts.yaml
paths: [scripts/**]
custom:
  shellcheck:
    type: lint
    run: [shellcheck, "{file}"]
    each: ["scripts/*.sh"]
    reads: []
```

Traps:

- Without `reads` a `custom` runs in every gate, because fastgate can't know what it opens.
- A script that a command names counts by itself. A file that it opens, such as `licences.json`, does not.
- `fastgate lint` runs the built-in checks and each `custom` with `type: lint` or `format`. `fastgate gate` runs every `custom`, and `fastgate run web.eslint` only that one.
