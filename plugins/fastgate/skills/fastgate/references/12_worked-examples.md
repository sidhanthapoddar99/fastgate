# Worked examples for complex setups

Open this page when a project needs more than one template shows: several languages in one repository, a step that makes files the tests read, database suites, services in Docker, or a project's own linters in the gate. Each section gives the tree it fits, every config file in full, the traps, and the commands that prove the config. Copy the section closest to the project, then change the names and paths to the project's own. `02_config.md` holds every key's detail. A test loads every section here through fastgate's config loader, so each one loads as written.

Each block starts with a comment that names its file. A boundary's file is `.fastgate/boundaries/<name>.toml`. A boundary cannot share its name with a target or a group (FG2047), so a file `web.toml` that holds `[target.web]` is refused.

## A monorepo of three languages

The tree:

```text
Cargo.toml, Cargo.lock, rust-toolchain.toml   a Cargo workspace with members = ["crates/*"]
crates/core/, crates/server/                  Rust; server's `api` test also reads crates/core/fixtures/
services/ml/                                  Python with uv: pyproject.toml, uv.lock, .venv/
apps/web/                                     TypeScript tested with Vitest: package.json, bun.lock, tsconfig.json
schema/api.json                               the API that all three read
scripts/gen-types.sh                          writes apps/web/src/gen/ from schema/api.json
.mise.toml                                    pins node, python and uv for every project
docs/, README.md, .github/                    read by no test
```

```toml
# fastgate.toml
[general]
min-version = "0.4.0"         # the oldest fastgate that every machine and CI job runs

[boundaries]
docs = "exclude"              # Markdown, docs/ and README count for no test

# A rule decides only a path that no boundary owns, so it never takes a path from a boundary.
# The first rule that matches wins.
[[rule]]
paths = [".github/**"]        # CI files: no test reads them, so a change there selects nothing
ignore = true

[[rule]]
paths = ["scripts/gen-types.sh"]
owner = "api-users"           # the generator feeds the web client and the Python service

# A group names targets that a rule can select together. `reaches` also runs what those targets
# reach. `selects` would pick them alone.
[group.api-users]
reaches = ["web", "ml"]
```

```toml
# .fastgate/boundaries/shared.toml
# Files every project reads. This boundary has no target. Each boundary that lists it in `uses`
# runs when it changes. `uses` points one way, so a change in crates/ does not reach apps/web/.
paths = [
    "schema/**",
    ".mise.toml",
    "fastgate.toml",
    ".fastgate/**",
]
```

```toml
# .fastgate/boundaries/crates.toml
paths = [
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/**",
    "crates/**",
]
uses = ["shared"]

# One target for the whole workspace, with no `packages`, `features`, `env`, `needs` or `cwd`.
# A run over a change then runs only the crates that the edit reaches through Cargo's graph.
[target.rust]
runner = "rust"

# Cargo cannot see that server's tests read core's fixtures. This table names the reader, so an
# edit to a fixture runs core, the crates built from it, and server's `api` test.
[target.rust.data-readers]
"crates/core/fixtures/**" = ["server --test api"]

# Clippy on both gate rungs, with the same root, version and arguments. The typecheck rung then
# reuses the lint result, and a changed .rs file is covered on both rungs (FG9016).
[target.rust-clippy]
runner = "clippy"
rung = "lint"
version = "0.1.100"           # what `cargo clippy --version` prints
follows = ["rust"]

[target.rust-clippy-types]
runner = "clippy"
rung = "typecheck"
version = "0.1.100"
follows = ["rust"]

[target.rust-fmt]
runner = "rustfmt"
rung = "format"
version = "1.11.0-stable"     # what `rustfmt --version` prints
follows = ["rust"]
```

```toml
# .fastgate/boundaries/service.toml
paths = ["services/ml/**"]
uses = ["shared"]

[target.ml]
runner = "pytest"
cwd = "services/ml"           # fastgate finds services/ml/.venv; run `uv sync` first, it installs nothing
reaches = ["web"]             # web's tests call this service's API, so a change here runs web too

[target.ml-ruff]
runner = "ruff"
rung = "lint"
root = "services/ml"
executable = ".venv/bin/ruff" # relative to `root`
version = "0.17.7"
follows = ["ml"]

# A Python type checker on the typecheck rung, because that rung runs for the other languages
# and a changed .py file needs a unit there too (FG9016).
[target.ml-mypy]
runner = "mypy"
rung = "typecheck"
root = "services/ml"
executable = ".venv/bin/mypy"
version = "2.4.1"
paths = ["src", "tests"]
follows = ["ml"]
```

```toml
# .fastgate/boundaries/frontend.toml
paths = ["apps/web/**"]
uses = ["shared"]

[target.web]
runner = "vitest"
cwd = "apps/web"

[target.web-oxlint]
runner = "oxlint"
rung = "lint"
root = "apps/web"
executable = "node_modules/.bin/oxlint"
version = "1.98.0"
follows = ["web"]

[target.web-tsc]
runner = "tsc"
rung = "typecheck"
root = "apps/web"
executable = "node_modules/.bin/tsc"
version = "7.0.2"
follows = ["web"]
```

What each kind of change selects:

| A change to | Runs | Because of |
|---|---|---|
| `schema/api.json` | `rust`, `ml`, `web` | each boundary `uses` shared |
| `services/ml/...` | `ml`, `web` | `reaches` on `ml` |
| `scripts/gen-types.sh` | `ml`, `web` | the rule and its group |
| `crates/core/fixtures/x.json` | `rust`: core, the crates built from it, and server's `api` test | `data-readers` |
| `.github/workflows/ci.yml` | nothing | the `ignore` rule |

Traps:

- Put `fastgate.toml`, `.fastgate/**` and the tool pins in one shared boundary, not in each boundary's `paths`. A copy in each file drifts when someone adds a boundary.
- Never give the whole-workspace Rust target `packages`, `features`, `env`, `needs`, `wrap` or `cwd`, because any of them turns off the narrowing by Cargo's graph and `data-readers`. Put such a suite in a second target beside it.
- Give every language a native unit on each gate rung that runs, or `fastgate gate` ends `could-not-run` on a change to that language's files (FG9016). A rung that the project leaves out goes in `[gate] without`, which only works while the rung has no unit at all.
- Take each tool's `version` from the tool the project pins. The values here are examples.

Prove it:

- `fastgate check` loads the config and checks every glob against the tracked files.
- `fastgate plan --explain schema/api.json` and `fastgate plan --changed main` show what a change selects, and why.
- `fastgate gate --delta main` runs every rung once over the branch.

## Preparation steps whose outputs tests read

The tree: `proto/` holds `orders.proto` and `users.proto`. `scripts/gen-protos.sh` writes Python and TypeScript code from them. `services/api/` is a Python service tested with pytest, and `web/` is a TypeScript client tested with Vitest. `data/seed.csv` and `scripts/build-fixtures.sh` make the SQLite fixtures that the API's fixture tests open at the fixed path `gen/fixtures/`, which Git ignores.

```toml
# fastgate.toml
[boundaries]
docs = "exclude"

[gate]
without = ["lint", "typecheck"]   # only to keep this example short; a real project names its units

# A step prepares files that tests read. It runs from the project root, because a step has no
# `cwd`. It runs before the first target that `needs` it, and at most once per run. It passes
# only when it exits 0 within `timeout` and every process it started has ended.
#
# Write what the step makes below $FASTGATE_RUN_DIR, the run's staging folder. When every waiting
# target lists the same steps in the same order, the step runs once and each target gets its own
# copy of that folder.
[step.protos]
description = "Python and TypeScript code from proto/"
command = ["sh", "scripts/gen-protos.sh"]     # writes "$FASTGATE_RUN_DIR/gen/py" and ".../gen/ts"
# What the step reads. Each input counts by its content in the pass key of every target that
# needs the step, even when Git ignores it or no boundary owns it. A change to one selects those
# targets under --changed. Name files literally: a glob (* ? [ {) puts the run under an
# account-wide lock, so two worktrees cannot run such targets at once.
inputs = ["proto/orders.proto", "proto/users.proto", "scripts/gen-protos.sh"]
timeout = "5m"                                # the default is 60m
env = { PROTO_ROOT = "{root}/proto" }         # {root} is each checkout's own path; worktrees still share passes

# A tool that must find the files at a fixed path in the checkout gets them through `outputs`.
# Outputs under a Git-ignored path count in no key and are never watched, so a fresh write keeps
# the pass. Any `outputs` puts the run under the same account-wide lock as a glob input.
[step.fixtures]
description = "The SQLite fixtures the API's fixture tests open"
command = ["sh", "scripts/build-fixtures.sh"] # writes gen/fixtures/*.db from data/seed.csv
inputs = ["data/seed.csv", "scripts/build-fixtures.sh"]
outputs = ["gen/fixtures/**"]
```

```toml
# .fastgate/boundaries/server.toml
paths = ["services/api/**", "proto/**"]

[target.api]
runner = "pytest"
cwd = "services/api"
paths = ["tests/unit"]
needs = ["protos"]        # name every step whose files the target reads; without it the target
                          # starts beside the step and finds no generated code

[target.api-fixtures]
runner = "pytest"
cwd = "services/api"
paths = ["tests/fixtures"]
needs = ["fixtures"]
```

```toml
# .fastgate/boundaries/client.toml
paths = ["web/**", "proto/**"]

[target.web]
runner = "vitest"
cwd = "web"
needs = ["protos"]        # the same steps in the same order as `api`, so one step run serves both
```

Traps:

- A step that leaves a process running fails (FG6027), and every target that needs it does not run (FG6025): the run exits 3. Start a service in a step only when it detaches, as `docker compose up --detach` does.
- A step's `env` that sets `PATH`, or an input or output outside the checkout, stores no pass for the targets that need the step. `fastgate why <target>` names the cause.
- A target with `cache-inputs = "declared"` stores no pass while a step it needs names no `inputs`.
- `needs` on the whole-workspace Rust target turns off the narrowing by Cargo's graph, and on a Go target Go runs every package. Put the step on the narrow target that reads its files.
- A name in `needs` with no `[step.<name>]` stops the load (FG6001). A `[step.*]` table in a boundary's file stops it too (FG2053), because steps belong to the whole project.
- A step's input edited while the step runs stores no pass, and the run exits 3.

Prove it:

- `fastgate plan --explain proto/orders.proto` selects `api` and `web`.
- Run `fastgate run` twice. The second run reuses both targets and starts no step.
- `fastgate check --reads api` lists any file the tests read that no boundary, step input or `reads` counts.

## Database suites

The tree: a Rust crate `store` with database cases marked `#[ignore]`, a Python API tested with pytest-xdist, and a folder of SQL report checks run by `reports/check.sh`. All three use one schema that `scripts/migrate.sh` builds from `migrations/`. Every database suite needs Linux and Docker. `02_config.md` § A fresh database for each case and § A PostgreSQL server for each pytest-xdist worker hold each key's detail.

```toml
# fastgate.toml
[general]
min-version = "0.4.1"         # 0.4.0 and older refuse `database` on a command target (FG6002)

[boundaries]
docs = "exclude"

[gate]
without = ["lint", "typecheck"]   # only to keep this example short

# One template database, built once per run from the migrations and again when an input changes.
# Each Rust case, each command launch and each file of a per-file command gets a fresh copy.
# A [database.*] table goes in fastgate.toml or an included file, never in a boundary's file.
[database.app]
description = "The app's schema, migrated"
image = "postgres:18"                          # pin what production runs; the image's ID keys the pass
schemas = ["app"]                              # each copy renames it to a fresh name
inputs = ["migrations/*.sql", "scripts/migrate.sh"]   # required: an empty list stops the load (FG2013)
build-template = ["sh", "scripts/migrate.sh"]  # runs once per schema, with FASTGATE_DB_URL naming it
# The build sees almost no variables of the run: give it what its script reads.
build-env = { DATABASE_URL = "{url}" }
settings = ["max_prepared_transactions=4"]     # passed to the server as `-c name=value`
env = { APP_DATABASE_URL = "{url}" }           # what the tests read; DATABASE_URL and PG* are set too

# Commands around each copy, for state the project keeps outside the database. Each runs for every
# Rust case and every command launch, so keep them fast. `cases` limits a hook to some cases.
[database.app.after-copy]
command = ["sh", "scripts/seed-files.sh"]

[database.app.before-drop]
command = ["sh", "scripts/drop-files.sh"]      # must be safe to run twice

# pytest-xdist gets one private server per worker. It needs a table of its own: one shard and no
# commands around copies.
[database.api]
image = "postgres:18"
schemas = ["api"]
inputs = ["migrations/*.sql", "scripts/migrate.sh"]
build-template = ["sh", "scripts/migrate.sh"]
build-env = { DATABASE_URL = "{url}" }
```

```toml
# .fastgate/boundaries/storage.toml
paths = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "crates/**", "migrations/**", "scripts/**"]

# The whole workspace without a database, so a run over a change runs only the crates it reaches.
[target.rust]
runner = "rust"

# The database cases carry #[ignore], so `cargo test` and the target above skip them. Each case
# runs on its own copy, beside the others.
[target.store-db]
runner = "rust"
packages = ["store"]
run-ignored = "only"
database = "app"
# Put no database URL in this target's `env`: fastgate removes every variable of the target that
# leads to a database, so the test would see it empty. The table's `env` is the place.
```

```toml
# .fastgate/boundaries/service.toml
paths = ["services/api/**", "migrations/**", "scripts/migrate.sh"]

[target.api]
runner = "pytest"
cwd = "services/api"
split = false                                  # required with worker-urls-env
database = "api"
worker-urls-env = "TEST_WORKER_DATABASE_URLS"  # one URL per xdist worker, separated by spaces, gw0 first
# Leave -n and --numprocesses out of `args`: fastgate sets the worker count from the run's grant.
```

```toml
# .fastgate/boundaries/reports.toml
paths = ["reports/**", "migrations/**", "scripts/migrate.sh"]

# Each SQL report check runs on its own fresh copy. The command finds it in DATABASE_URL and in
# APP_DATABASE_URL from the table's `env`. Every other variable that leads to a database, such as
# PGSERVICE, is taken away.
[target.report-checks]
runner = "command"
database = "app"
per-file = { files = ["reports/sql/*.sql"], command = ["sh", "reports/check.sh", "{file}"] }
timeout = "10m"           # the command gets what is left once its copy and after-copy are ready
```

Traps:

- The template build starts with a nearly empty environment: `PATH`, `HOME`, the user, the locale, `FASTGATE_DB_URL` and `build-env`. A migration script that reads `DATABASE_URL` sees nothing unless `build-env` sets it, and the template build fails (FG7007).
- A hook script that starts `docker`, even in a branch that never runs, makes the target run every time, because fastgate cannot see what the container keeps. Keep Docker out of the scripts a database target starts.
- A command that starts `fastgate db session` or `fastgate wrap-db` itself is refused (FG2013), because the target's session already serves it.
- `--filter`, `--case` or a skip entry on the pytest-xdist target stops it (FG6024), because its servers serve the whole suite only.
- In a boundary's file, `database = "<name>"` at the top gives every target of the file that database. Set it on each target instead.
- A server that is full stops a case (FG7017). Raise `max-connections` in the global `[db]` table, then run `fastgate db gc --stop` once nothing runs, so the next run starts a new server.

Prove it:

- `fastgate check` checks every table, name and glob.
- `fastgate plan --explain migrations/0002_orders.sql` selects all three targets, because a change to a database input selects every target on that database.
- `fastgate db status` lists the servers and copies a run left behind.

## Docker services

The tree: `backend/` is a Python service whose tests talk to PostgreSQL, Redis and a search server that `compose.test.yaml` starts. The search server's image is built from `docker/search/`. `worker/` is a Go module whose tests start PostgreSQL themselves with Testcontainers.

```toml
# fastgate.toml
[boundaries]
docs = "exclude"

[gate]
without = ["lint", "typecheck"]   # only to keep this example short

# A step that starts the services. It passes when its command exits 0 and every process it started
# has ended, so the services must outlive it, as containers do. It must be safe to run again, as
# `up --detach --wait` is. A target that reuses its pass starts no step.
[step.stack]
description = "PostgreSQL, Redis and the search test image"
command = ["docker", "compose", "--file", "compose.test.yaml", "up", "--detach", "--wait", "--build"]
timeout = "5m"
```

```toml
# .fastgate/boundaries/server.toml
# The Compose file and the Dockerfile it builds are inputs, because an image name alone cannot
# say how a container starts.
paths = ["backend/**", "compose.test.yaml", "docker/**"]

[target.backend]
runner = "pytest"
cwd = "backend"
needs = ["stack"]
# Every image the containers start from. The pass holds each image's ID, asked of
# `docker image inspect`, which starts and pulls nothing. A new ID runs the target again.
# Without this list, a target whose command or step names docker runs every time. Name the images
# only when each test sets up the data it reads and nothing outside the checkout is mounted.
# A built image needs a fixed name in the Compose file, because Compose's own name holds the
# folder's name, which differs between worktrees.
container-images = ["postgres:18", "redis:8", "shop/search-test:1"]
# The ports must match compose.test.yaml. Two worktrees share these containers, which is safe only
# because each test sets up the data it reads.
env = { DATABASE_URL = "postgresql://test:test@127.0.0.1:55432/test", REDIS_URL = "redis://127.0.0.1:56379" }
```

```toml
# .fastgate/boundaries/jobs.toml
paths = ["worker/**"]

# The tests start their own containers with Testcontainers, so no step. Name the images anyway,
# or fastgate keeps the pass after an image changes. With no engine word in the command, fastgate
# asks `docker` for the IDs.
[target.worker]
runner = "go"
cwd = "worker"
container-images = ["postgres:18"]
```

Traps:

- Keep `container-images` in step with the Compose file by hand. fastgate does not compare them, and an image left out can change without a rerun.
- An engine the command picks itself, such as `--context`, `--host` or `DOCKER_HOST=`, makes the target run every time, because fastgate cannot ask that engine for the IDs.
- Without the `docker` command, such as on Podman with no docker CLI, a Testcontainers target cannot key its images and runs every time.
- `kubectl`, `ssh` and `scp` in a command make the target run every time. `container-images` does not change that.
- After an update to 0.4.1, each target with `container-images` runs once fresh. When it runs, `go test` gets `-count=1` and CTest programs run again, so no tool's own cache answers for another image.

Prove it:

- Run `fastgate run` twice. `fastgate why backend` after the second run says the pass held.
- `docker pull redis:8` that brings a new ID makes the next run start `backend` again.

## Command units on the gate's rungs

A command unit is a `runner = "command"` target with a `rung`. `fastgate gate` runs it on that rung, so the project's own linters, formatters and checks run inside the gate with the native units. The tree: `apps/web/` is TypeScript tested with Vitest and linted by ESLint and Prettier as well as oxlint, `services/api/` is Python, `tools/cli/` is a Go module, and `scripts/check-generated.sh` checks that the generated files in `apps/web/src/gen/` match `schema/api.json`.

```toml
# fastgate.toml
[general]
min-version = "0.4.1"         # 0.4.0 refuses `rung = "check"` and stops the gate on a command unit

[boundaries]
docs = "exclude"
```

```toml
# .fastgate/boundaries/frontend.toml
paths = ["apps/web/**", "schema/**"]

[target.web]
runner = "vitest"
cwd = "apps/web"

# Native units: they cover the changed .ts files on both rungs (FG9016).
[target.web-oxlint]
runner = "oxlint"
rung = "lint"
root = "apps/web"
executable = "node_modules/.bin/oxlint"
version = "1.98.0"
follows = ["web"]

[target.web-tsc]
runner = "tsc"
rung = "typecheck"
root = "apps/web"
executable = "node_modules/.bin/tsc"
version = "7.0.2"
follows = ["web"]

# ESLint has no native unit, so it runs as a command unit on the lint rung. It runs when a change
# selects `web`, keeps its pass while nothing it reads changed, and fails the rung when it exits
# non-zero. It covers no file for FG9016, so oxlint above stays.
[target.web-eslint]
runner = "command"
rung = "lint"
cwd = "apps/web"
command = ["node_modules/.bin/eslint", "--max-warnings=0", "src"]
follows = ["web"]

# A formatter's check. A command on the format rung shows in the lint rung's row.
[target.web-prettier]
runner = "command"
rung = "format"
cwd = "apps/web"
command = ["node_modules/.bin/prettier", "--check", "src"]
follows = ["web"]

# The check rung runs after the tests, on the tree as the tests left it, so a check of the whole
# tree belongs there, such as generated files that must match their source.
[target.types-fresh]
runner = "command"
rung = "check"
command = ["sh", "scripts/check-generated.sh"]   # regenerates into a temporary folder and diffs
```

```toml
# .fastgate/boundaries/service.toml
paths = ["services/api/**"]

[target.api]
runner = "pytest"
cwd = "services/api"

[target.api-ruff]
runner = "ruff"
rung = "lint"
root = "services/api"
executable = ".venv/bin/ruff"
version = "0.17.7"
follows = ["api"]

[target.api-mypy]
runner = "mypy"
rung = "typecheck"
root = "services/api"
executable = ".venv/bin/mypy"
version = "2.4.1"
paths = ["src", "tests"]
follows = ["api"]
```

```toml
# .fastgate/boundaries/tools.toml
paths = ["tools/cli/**"]

[target.cli]
runner = "go"
cwd = "tools/cli"

# Go has no native unit, and FG9016 asks for none for .go files, so a command unit is enough.
[target.cli-vet]
runner = "command"
rung = "lint"
cwd = "tools/cli"
command = ["go", "vet", "./..."]
follows = ["cli"]
```

Traps:

- A command unit never covers a changed `.rs`, `.py`, `.ts` or `.js` file. Each rung that runs still needs a native unit for those, or it ends `could-not-run` (FG9016).
- `fastgate lint` and `fastgate typecheck` alone stop with exit 3 (FG9014) when a change selects a command unit. `fastgate gate` runs it, and `fastgate run <name>` runs it alone.
- A rung that holds any unit, a command unit included, cannot go in `[gate] without` (FG2013).
- A command unit takes a test target's keys, such as `env`, `wrap`, `needs` and `timeout`. A native unit refuses them (FG6002). A boundary's top-level `env` or `wrap` is copied into every target of the file, so keep native units in a file whose top sets none.
- `include-ignored` on a command unit makes a change to a Git-ignored file it reads select it, even when `git status` shows nothing.

Prove it:

- `fastgate plan --rung lint --changed main` and `fastgate plan --rung check --changed main` list the units a change selects, with the reason for each.
- `fastgate gate --delta main --json` lists each rung's command units under `details.commands`, with `reused` for those that kept their pass.
