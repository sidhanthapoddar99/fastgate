# Worked examples for complex setups

Open this page when a project needs more than one template shows. Each section is one project: the tree it fits, every config file in full, the traps that this project shows, and the commands that prove the config. Copy the section closest to the project, then change the names and paths to the project's own. `02_config.md` holds each key's rules, and `04_reuse.md` what keeps a pass. A test loads every section here through fastgate's config loader, so each one loads as written.

Each example names the oldest fastgate that reads its keys as `min-version`. A `tsc` unit runs as `bun check` when the project has a Bun that can: `fastgate why web-tsc` shows the choice.

Contents:

- § A monorepo of three languages: Rust, Python and TypeScript with a shared boundary, a rule, a group and `data-readers`
- § Preparation steps whose outputs tests read: a step that generates code, and how each tool finds it
- § Database suites: Rust cases, a pytest-xdist suite and per-file SQL checks, each on a fresh copy
- § Docker services: a Compose stack started by a step, and Testcontainers
- § Command units on the gate's rungs: a project's own linters, formatters and checks in `fastgate gate`

Each block starts with a comment that names its file. A boundary's file is `.fastgate/boundaries/<name>.toml`. A boundary cannot share its name with a target or a group (FG2047), so a file `web.toml` that holds `[target.web]` is refused.

## A monorepo of three languages

The tree:

```text
Cargo.toml, Cargo.lock, rust-toolchain.toml   a Cargo workspace with members = ["crates/*"]
crates/core/, crates/server/                  Rust; server's `api` test also reads crates/core/fixtures/
services/ml/                                  Python with uv: pyproject.toml, uv.lock, .venv/
apps/web/                                     TypeScript tested with Vitest: package.json, bun.lock, tsconfig.json
schema/api.json                               the API that all three read
scripts/gen-types.sh                          writes apps/web/src/gen/ and services/ml/src/ml/gen/ from schema/api.json
.mise.toml                                    pins node, python and uv for every project
docs/, README.md, .github/                    read by no test
```

```toml
# fastgate.toml
[general]
min-version = "0.4.2"         # the newest release whose keys this config uses, and no older than fastgate reads (`02_config.md` § Which version a key needs)

[boundaries]
docs = "exclude"              # Markdown, docs/ and README count for no test

# A rule decides only a path that no boundary owns, so it never takes a path from a boundary.
# The first rule that matches wins.
[[rule]]
paths = [".github/**"]        # CI files: no test reads them, so a change there selects nothing
ignore = true

[[rule]]
paths = ["scripts/gen-types.sh"]
owner = "api-users"           # the generator writes code for the web client and the Python service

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

# One target for the whole workspace, with none of the keys that turn off narrowing
# (`02_config.md` § Which packages a changed data file runs, last bullet). A run over a change
# then runs only the crates that the edit reaches through Cargo's graph.
[target.rust]
runner = "rust"

# Cargo cannot see that server's tests read core's fixtures. This table names the reader, so an
# edit to a fixture runs core, the crates built from it, and server's `api` test.
[target.rust.data-readers]
"crates/core/fixtures/**" = ["server --test api"]

# Clippy on the lint rung. A passing Clippy has type-checked every module it checked, so the
# gate's typecheck rung takes its pass, and a changed Rust file is covered on both rungs (FG9016)
# by one Clippy run.
[target.rust-clippy]
runner = "clippy"
rung = "lint"
version = "0.1.100"           # what `cargo clippy --version` prints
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
# and a changed Python file needs a unit there too (FG9016).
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

What each kind of change selects, as `fastgate plan --explain <path>` shows it:

| A change to | Runs | Because of |
|---|---|---|
| `schema/api.json` | `rust`, `ml`, `web` | each boundary `uses` shared |
| `services/ml/...` | `ml`, `web` | `reaches` on `ml` |
| `scripts/gen-types.sh` | `ml`, `web` | the rule and its group |
| `crates/core/fixtures/x.json` | `rust`: core, the crates built from it, and server's `api` test | `data-readers` |
| `.github/workflows/ci.yml` | nothing | the `ignore` rule |

Traps:

- Put `fastgate.toml`, `.fastgate/**` and the tool pins in one shared boundary, not in each boundary's `paths`, because a copy in each file drifts when someone adds a boundary.
- Keep the whole-workspace Rust target free of the keys that turn off narrowing (`02_config.md` § Which packages a changed data file runs, last bullet). Put a suite that needs one in a second target beside it.
- Give every language a native unit on each gate rung that runs. A change to a source file FG9016 covers (`03_commands.md` § `fastgate gate`) with no unit on a rung leaves that rung `could-not-run`.
- Take each tool's `version` from the tool the project pins. The values here are examples.

Prove it:

- `fastgate check` loads the config and checks every glob against the tracked files.
- `fastgate plan --explain <path>` for each row of the table above gives that row's targets.
- `fastgate gate --delta main` runs every rung once over the branch.

## Preparation steps whose outputs tests read

The tree: `proto/orders.proto` and `proto/users.proto` describe the API. `scripts/gen-protos.sh` generates Python and TypeScript code from them into the folder that `FASTGATE_RUN_DIR` names. `services/api/` is a Python service tested with pytest, and `web/` is a TypeScript client tested with Vitest. Both import the generated code. `02_config.md` § Preparation steps holds the rules of a step: when it runs once for several targets, what its keys count for, and when it locks the run.

```toml
# fastgate.toml
[general]
min-version = "0.4.2"         # the newest release whose keys this config uses, and no older than fastgate reads (`02_config.md` § Which version a key needs)

[boundaries]
docs = "exclude"

[gate]
without = ["lint", "typecheck"]   # only to keep this example short; a real project names its units

# The step writes the generated code below $FASTGATE_RUN_DIR, not into the checkout, so it needs
# no `outputs` and the run keeps its targets side by side. Both targets below need this step alone,
# which meets the rule in `02_config.md` § Preparation steps for one step run that serves them all.
[step.protos]
description = "Python and TypeScript code from proto/"
command = ["sh", "scripts/gen-protos.sh"]     # writes "$FASTGATE_RUN_DIR/gen/py" and ".../gen/ts"
inputs = ["proto/orders.proto", "proto/users.proto", "scripts/gen-protos.sh"]   # each file by name: a glob locks the run
timeout = "5m"
```

```toml
# .fastgate/boundaries/protocol.toml
# The protocol and its generator, which both clients read. No target: each boundary that lists it
# in `uses` runs when it changes.
paths = ["proto/**", "scripts/gen-protos.sh"]
```

```toml
# .fastgate/boundaries/server.toml
paths = ["services/api/**"]
uses = ["protocol"]

[target.api]
runner = "pytest"
cwd = "services/api"
needs = ["protos"]        # without it the target starts beside the step and finds no generated code
```

```toml
# .fastgate/boundaries/client.toml
paths = ["web/**"]
uses = ["protocol"]

[target.web]
runner = "vitest"
cwd = "web"
needs = ["protos"]
```

A target's `env` fills only `{root}`, so it cannot name the run folder. Each tool reads `FASTGATE_RUN_DIR` itself, which fastgate sets for every target to the folder that holds what its steps staged:

```python
# services/api/tests/conftest.py
import os
import sys
from pathlib import Path

# The step's generated code. Outside fastgate, set FASTGATE_RUN_DIR to a folder and run
# scripts/gen-protos.sh first.
sys.path.insert(0, str(Path(os.environ["FASTGATE_RUN_DIR"]) / "gen" / "py"))
```

```ts
// web/vitest.config.ts
import { join } from "node:path";
import { defineConfig } from "vitest/config";

const run = process.env.FASTGATE_RUN_DIR;
if (!run) throw new Error("set FASTGATE_RUN_DIR and run scripts/gen-protos.sh first");

export default defineConfig({
  resolve: { alias: { "@gen": join(run, "gen", "ts") } },   // import { Order } from "@gen/orders"
});
```

Traps:

- Name the step in `needs` on every target that imports the generated code. A target without it starts at once and fails on a missing import.
- A successful shared recipe that changes watched inputs gets one retry with fresh staging. Keep generated files under `FASTGATE_RUN_DIR` to avoid that retry.
- The step passes only when every process it started has ended, on Linux too (FG6027), and each target that needs a failed step does not run (FG6025). So `gen-protos.sh` must not leave a watcher or a server behind.

Prove it:

- `fastgate plan --explain proto/orders.proto` selects `api` and `web`.
- Run `fastgate run` twice. The second run reuses both targets and starts no step.
- `fastgate check --reads api` lists any file the tests read that no boundary, step input or `reads` counts.

## Database suites

This section shows `[database.<name>]` tables. For a new database, start from the resource file in `18_resources.md` § PostgreSQL instead; `templates/fullstack/` and `templates/apps-stack/` show one in a whole project.

The tree: a Rust crate `store` with database cases marked `#[ignore]`, a Python API tested with pytest-xdist, and a folder of SQL report checks run by `reports/check.sh`. All three use one schema that `scripts/migrate.sh` builds from `migrations/`, and `scripts/seed-files.sh` and `scripts/drop-files.sh` set up files beside each copy. Every database suite needs Linux and Docker. `02_config.md` § A fresh database for each case and § A PostgreSQL server for each pytest-xdist worker hold each key's rules.

```toml
# fastgate.toml
[general]
min-version = "0.4.3"         # the newest release whose keys this config uses (`02_config.md` § Which version a key needs): `connections-per-case`

[boundaries]
docs = "exclude"

[gate]
without = ["lint", "typecheck"]   # only to keep this example short

# A [database.*] table never goes in a boundary's file (FG2053). `02_config.md` § Which file
# takes which key lists where it may go.
[database.app]
description = "The app's schema, migrated"
image = "postgres:18"
schemas = ["app"]
inputs = ["migrations/*.sql", "scripts/migrate.sh"]   # a change to one selects every target on this database
build-template = ["sh", "scripts/migrate.sh"]
build-env = { DATABASE_URL = "{url}" }       # migrate.sh reads DATABASE_URL, and the build sees no other
settings = ["max_prepared_transactions=4"]
env = { APP_DATABASE_URL = "{url}" }         # where the tests look for their copy
connections-per-case = 24                    # the store's pool opens up to 24 at once in one case

# Hooks run for every Rust case and every command launch, so keep them fast.
[database.app.after-copy]
command = ["sh", "scripts/seed-files.sh"]

[database.app.before-drop]
command = ["sh", "scripts/drop-files.sh"]    # must be safe to run twice

# The pytest-xdist suite needs a table of its own: one shard and no hooks.
[database.api]
image = "postgres:18"
schemas = ["api"]
inputs = ["migrations/*.sql", "scripts/migrate.sh"]
build-template = ["sh", "scripts/migrate.sh"]
build-env = { DATABASE_URL = "{url}" }
```

```toml
# .fastgate/boundaries/storage.toml
# No migrations or scripts here: the tables' `inputs` and hook scripts select the database
# targets already, and a copy here would also run the whole workspace on a migration change.
paths = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "crates/**"]

# The whole workspace without a database, so a run over a change runs only the crates it reaches.
[target.rust]
runner = "rust"

# The database cases carry #[ignore], so `cargo test` and the target above skip them.
[target.store-db]
runner = "rust"
packages = ["store"]
run-ignored = "only"
database = "app"          # on the target, not at the top of the file (see the traps)
```

```toml
# .fastgate/boundaries/service.toml
paths = ["services/api/**"]

[target.api]
runner = "pytest"
cwd = "services/api"
split = false
database = "api"
worker-urls-env = "TEST_WORKER_DATABASE_URLS"
```

```toml
# .fastgate/boundaries/reports.toml
paths = ["reports/**"]

# Each SQL file runs on its own fresh copy.
[target.report-checks]
runner = "command"
database = "app"
per-file = { files = ["reports/sql/*.sql"], command = ["sh", "reports/check.sh", "{file}"] }
timeout = "10m"
```

Traps:

- Put a variable that leads to a database in the table's `env`, not in a target's, because fastgate removes it from the target and the test sees it empty.
- Set `database` on `store-db`, not at the top of `storage.toml`. A key at a boundary file's top passes to every target in the file, so `rust` would get the database too: every migration change would then run the whole workspace, each case on its own copy.
- Keep Docker out of `seed-files.sh` and `drop-files.sh`. A hook script that starts `docker`, even in a branch that never runs, makes every target on the database run every time.
- `--filter`, `--case` or a skip entry on `api` stops it (FG6024), because its worker servers serve the whole suite only. Run it whole.
- Set `connections-per-case` to the most connections one case opens at once, such as its pool's size, not to the number that made a red run green. Each case of every target on the table reserves that many, so a number far above the need runs fewer cases at once on the same server. A case that opens more is refused by PostgreSQL and the target cannot run (FG7022), on every machine alike.
- A server with no free connection stops a case (FG7017). Wait and run again. Ask the user to raise `[db] max-connections` in the home's file if it keeps happening (`10_fg-codes.md` FG7017).

Prove it:

- `fastgate check` checks every table, name and glob.
- `fastgate plan --explain migrations/0002_orders.sql` selects `store-db`, `api` and `report-checks`, each because it "builds or serves the test database", and not `rust`.
- `fastgate db status` lists the servers and copies a run left behind.

## Docker services

`04_reuse.md` § Containers holds the rules for targets that use containers. This section shows them in one project. The tree: `backend/` is a Python service whose tests talk to PostgreSQL, Redis and a search server that `compose.test.yaml` starts. The search server's image is built from `docker/search/` and named `shop/search-test:1` in the Compose file. `worker/` is a Go module whose tests start PostgreSQL themselves with Testcontainers.

```toml
# fastgate.toml
[boundaries]
docs = "exclude"

[gate]
without = ["lint", "typecheck"]   # only to keep this example short

# `up --detach --wait` returns once the services are healthy and leaves no process of its own, so
# the step can pass, and it is safe to run again.
[step.stack]
description = "PostgreSQL, Redis and the search test image"
command = ["docker", "compose", "--file", "compose.test.yaml", "up", "--detach", "--wait", "--build"]
inputs = ["compose.test.yaml", "docker/search"]   # without it, every ignored file of the checkout counts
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
container-images = ["postgres:18", "redis:8", "shop/search-test:1"]   # every image compose.test.yaml starts
# The ports match compose.test.yaml.
env = { DATABASE_URL = "postgresql://test:test@127.0.0.1:55432/test", REDIS_URL = "redis://127.0.0.1:56379" }
```

```toml
# .fastgate/boundaries/jobs.toml
paths = ["worker/**"]

# The tests start their own containers with Testcontainers, so no step. Name the images anyway,
# or the pass outlives an image that changed.
[target.worker]
runner = "go"
cwd = "worker"
container-images = ["postgres:18"]
```

Traps:

- Two worktrees that run `backend` at once share the same containers on the same ports. That is safe here only because each test sets up the data it reads. A test that relies on data another test left needs containers of its own per run.
- Keep `container-images` in step with `compose.test.yaml` by hand. An image you add to the Compose file and not here can change without a rerun.
- The search image gets a fixed `image:` name in the Compose file, because Compose's own name for a built image holds the folder's name, which differs between worktrees.

Prove it:

- `fastgate plan --explain compose.test.yaml` selects `backend`.
- Run `fastgate run` twice. `fastgate why backend` after the second run says the pass held.

## Command units on the gate's rungs

A command unit is a `runner = "command"` target with a `rung`. `fastgate gate` runs it on that rung, beside the native units. `02_config.md` § Lint, format and typecheck units holds its rules. The tree: `apps/web/` is TypeScript tested with Vitest and checked by oxlint, ESLint and Prettier. `services/api/` is Python. `tools/cli/` is a Go module. `scripts/check-generated.sh` checks that the files in `apps/web/src/gen/` match `schema/api.json`.

```toml
# fastgate.toml
[general]
min-version = "0.4.2"         # the newest release whose keys this config uses, and no older than fastgate reads (`02_config.md` § Which version a key needs): command units in the gate

[boundaries]
docs = "exclude"
```

```toml
# .fastgate/boundaries/frontend.toml
paths = ["apps/web/**", "schema/**", "scripts/check-generated.sh"]

[target.web]
runner = "vitest"
cwd = "apps/web"

# Native units cover the changed TypeScript files on both rungs (FG9016).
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

# ESLint and Prettier have no native unit, so they run as command units. A command unit covers no
# file for FG9016, so oxlint stays beside ESLint.
[target.web-eslint]
runner = "command"
rung = "lint"
cwd = "apps/web"
command = ["node_modules/.bin/eslint", "--max-warnings=0", "src"]
follows = ["web"]

[target.web-prettier]
runner = "command"
rung = "format"               # the gate shows the format rung in its lint row
cwd = "apps/web"
command = ["node_modules/.bin/prettier", "--check", "src"]
follows = ["web"]

# The check rung runs after the tests, on the tree as the tests left it, so a check of generated
# files belongs there.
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

# FG9016 asks for no native unit for Go files, so a command unit is enough here.
[target.cli-vet]
runner = "command"
rung = "lint"
cwd = "tools/cli"
command = ["go", "vet", "./..."]
follows = ["cli"]
```

Traps:

- Prove this project with `fastgate gate`, not `fastgate lint`, because a lone `lint` or `typecheck` stops when a change selects a command unit (`03_commands.md` § `fastgate lint` and `fastgate typecheck`).
- Keep the native units in files whose top sets no `env`, `wrap` or `needs`, because a boundary's top-level keys pass to every target in the file, and a native unit refuses them (FG6002).

Prove it:

- `fastgate plan --rung lint --explain apps/web/src/a.ts` lists `web-oxlint` and `web-eslint`.
- `fastgate plan --rung check --explain scripts/check-generated.sh` lists `types-fresh`.
- `fastgate gate --delta main --json` lists each rung's command units under `details.commands`.
