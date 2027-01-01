# Resources: services that stay on while tests run

A database, a container, a Compose stack, a server of your own or an API is a service. It stands in `.fastgate/resources/<name>.yaml` as plain commands. fastgate starts it when a test that must run needs it, gives the test its address, shares it between groups and worktrees, and ends it when nobody needs it. When every test answers from its pass, nothing starts.

fastgate knows no product. For PostgreSQL, Docker and Compose copy a template and change it:

| You need | Copy from this skill's `templates/` |
|---|---|
| PostgreSQL, with a fresh copy for each test | `resources/database.yaml`, and `scripts/pg.sh` to `.fastgate/scripts/` |
| a Compose file of your own | the service `cache` in `resources/services.yaml`, and `compose.test.yaml` to the main folder |
| a program of your own | the service `mail` in `resources/services.yaml` |
| an API with a token | the service `payments` in `resources/services.yaml`, and `scripts/token.sh` |

A project that uses two of these: `templates/fullstack/`. Every option once: `templates/complete/resources/comprehensive.yaml`. Files that a check needs, and nothing that stays on, are a recipe (`21_recipes.md`).

```yaml
# .fastgate/resources/search.yaml
services:
  index:                                    # search.index
    request: { SEARCH_PORT: port }          # a free port
    env: { SEARCH_URL: "http://127.0.0.1:{SEARCH_PORT}" }
    export: [SEARCH_URL]                    # what the tests get
    reads: [tools/search/**]
    run:
      - [sh, tools/search/start.sh]         # reads $SEARCH_PORT, and leaves the server running
    ready: [sh, tools/search/ready.sh]
    cleanup:
      - [sh, tools/search/stop.sh]
```

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: python
resources: [search.index]                   # `search` alone means all services of the file
```

## Contents

- The options of a service
- When each command runs
- What a group of tests asks for: `refresh`
- Values and variables
- Who shares a service
- Memory
- Docker and Compose
- On a Mac
- PostgreSQL
- When a service fails

## The options of a service

At the top of the file `description`, `args` and `env` hold for all of its `services`. In a service:

| Key | Meaning |
|---|---|
| `run` | the commands that start it, from the project's main folder. A program that keeps running stands as `{ run: [bin/mail], background: true }`: fastgate watches it, ends it, and needs no `cleanup`. Without `run` it is something that runs elsewhere |
| `ready` | one command that ends well when the service works. Normal: a port of `request` answers |
| `refresh` | makes its data new. A list of commands, or the long form with `run`, `several` and `cleanup` |
| `cleanup` | ends what `run` started. It must do no harm when it runs twice, or when `run` broke off halfway |
| `request` | a free `port`, a `name` that nobody else uses, or an empty `folder`, by the variable that gets it |
| `env`, `args` | variables for the commands, and values for `{name}` |
| `export` | the names that reach the tests: from `env`, `request` or `$FASTGATE_ENV`. The rest stays inside |
| `reads` | the files that the commands open and don't name, docs too. A file, folder or script that a command names counts by itself (`21_recipes.md` § What you have to name in `reads`). `reads: []` says that they open nothing else. Without `reads`, `fastgate check` warns when it can't see what a command opens (FG2062) |
| `writes` | files that the commands make in the project, also a log that a command only names, as in `server >> logs/db.log`. Then other worktrees can't share the service |
| `depends-on` | services of the same file that start first and end last |
| `at-once` | so many tests may use it at the same time, over all groups and runs. With `refresh: each-test`, allow room for up to `at-once` + min(`at-once`, cores) copies, or twice the cores without `at-once`. Copies made ahead and those still being cleaned up share the extra places. On 64 cores, `at-once: 40` allows 80 copies |
| `limit`, `reuse`, `description` | time for the commands (`60m`); `reuse: false` runs every check that uses it each time; what it is |

## When each command runs

| Command | Runs |
|---|---|
| `run` | when a test needs the service and none is there, and again when something that it counts changed: `reads`, a script, a command, `env`, `args` |
| `ready` | once in each run, before the first use. When it fails, `cleanup` and `run` follow |
| `refresh` | once in each run before the first use, and when a group asks for it |
| `cleanup` under `refresh` | when a copy is no longer needed, once for each copy, and also when `refresh` failed or was stopped, for each copy that it had begun |
| `cleanup` | when nobody used the service for 30 minutes, when the queue needs its memory, after a crash, and before it starts anew. It is a plain command like `run` and starts in the project's folder. When a file of the service changed since the start, it runs first in a copy of the files as they were then, and only if that fails with the new ones |

A service with `run` stays on between runs, so the next run does not wait for it. One with `background: true` lives for one run.

- A service that needs a program or a file makes it in its own `run`. It can't wait for a recipe.
- Write a `cleanup` for everything that `run` starts, else nothing ends it.
- Find what you end by the `name` of `request`. A fixed name such as `test-db` can belong to somebody else.
- `fastgate resources status` shows which services fastgate keeps for reuse. A service can stay up for 30 minutes after its last use. The queue can reclaim its memory sooner. Run `fastgate resources gc` to end idle services now.
- When two checks share a service, the first can finish before a memory stop or Ctrl-C stops the second. After a memory stop, a `run` or `gate` retries once by itself when it can get more memory or run fewer checks at once (FG8038). The retry can reuse the first result once fastgate verifies the cleanup and the inputs. A reported memory kill in the service or an unconfirmed cleanup means another run. Check `fastgate why api.unit` for the most recent decision.
- Services work on Linux with systemd and on macOS (§ On a Mac). On Windows none does.
- A service with `background: true` is one for the whole run and gives no fresh copies, on any system. A group that asks it for `refresh` is refused when the config is read (`FG2013`); take `refresh` off the group, or start the service with `run` and `cleanup` instead of `background: true`.

## What a group of tests asks for: `refresh`

```yaml
test:
  unit:
    resources: [database.postgres]                       # as it is
  import:
    resources:
      - database.postgres: { refresh: true }             # fresh, and alone
  store:
    resources:
      - database.postgres:
          refresh: each-test                             # a copy for each test
          at-once: 10
          args: { seed: shop }
```

| Written | The group gets | Right for |
|---|---|---|
| nothing | the service as it is, together with other groups | tests that only read, or that clean up after themselves |
| `refresh: true` | the service fresh once, and for itself until the group ends | tests in one program that write, such as pytest or Vitest |
| `refresh: each-test` | a copy for each test. Nobody waits for another | Rust tests, and a `custom` with `each`, where each test is a program |

**Without `refresh`, a test can see what another one left.** It is then green or red by the order of the tests. Write `refresh` for every group that changes data, unless its tests make data of their own, such as a database for each one.

`refresh: each-test` is an error for pytest, Vitest, Jest and `bun test`, because they run many tests in one program. Write `refresh: true`, or let a fixture of the tests make the copies.

`args` other than the service's own give the group a service of its own. `at-once` lets only so many of these tests use it at the same time.

### `several`: many copies in one call

Making copies one by one starts a script for each. With `several: true` one call makes as many as `$FASTGATE_COPIES` says, and writes the variables of each to a file of its own, `$FASTGATE_ENV.1`, `$FASTGATE_ENV.2` and so on. This holds for one copy too, so a script has one way only. fastgate makes copies ahead of the tests.

```yaml
    refresh:
      run:
        - [sh, .fastgate/scripts/pg.sh, copy]
      several: true
      cleanup:
        - [sh, .fastgate/scripts/pg.sh, drop]     # gets the variables of the one copy
```

## Values and variables

- **`request` first.** Two worktrees run at the same time, so a fixed port or name breaks one of them. The service keeps its values for as long as it lives. The values never count for a pass, the line in the config does.
- **`export` names what the tests get.** Everything else, such as a password for the server, stays inside. A name in `export` that never got a value stops the group. Two services of one group may not export the same name.
- **Which value wins:** what a service exports beats the same name in `checks.env` and in the `env` of the boundary, and the group's own `env` beats the service.
- **A script hands on a value** by adding `NAME=value` to the file `$FASTGATE_ENV`. Later commands see it, and it wins over the same name in `env`. This is how a token or an address that is known only later reaches the tests. **Write the name first and make the thing after that**, because `cleanup` can end only what has a name.
- **Another name for the tests:** `env: { TEST_DATABASE_URL: "{DATABASE_URL}" }` in the group, or at the top of the boundary for all of them. An address with something added goes there too, `"{DATABASE_URL}?sslmode=disable"`, and not in the service, because each copy has an address of its own.
- **The commands see little of your shell:** `PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_*`, `TZ`, the names in `checks.variables.keep`, and `env`. So a `DATABASE_URL` of yours never leads a test to a real database. For a key that a script needs, name it in `keep`.
- **Never read a `.env` file**, and never hand it to a tool. It holds a person's settings and passwords.
- `$FASTGATE_RUN_DIR` is a folder of the run for a command's own files. `$FASTGATE_MEMORY` is the service's hard limit in bytes. `$FASTGATE_OWNER_PID` is a process that lives as long as what the command makes is needed.

What the service counts, its tests count too. So an edit to a migration in `reads` runs them again.

## Who shares a service

Groups, runs and worktrees use one and the same service when they want the same: the same `reads`, scripts, commands, `env`, `args` and services before it. Four worktrees with the same migrations share one server, and one with a new migration gets its own, with its own port and name.

**Without `request` there is only one place for it,** so two versions can't run side by side. A new version ends the old one first, and waits while a run still uses that. Write `request`, and nobody waits.

A group with `refresh: true` gets one that nobody else holds, a second one if need be. A service with `writes` stays in its worktree, and one with `background: true` in its run.

## A moved cleanup program

With `cleanup: [db-client, remove, "{DB_NAME}"]`, `fastgate resources gc` can find a missing installed `db-client` again on the saved search path when it uses the saved service files. A command written as a path stays at that path. If the program is gone altogether, restore it and retry. A failed cleanup leaves the service charged.

## Memory

A measurable local service (with `cleanup` and a generated `name` in `request`) starts on Linux with a hard limit of a quarter of the machine's memory, at least 3 GiB and at most 6 GiB, while the queue reserves 3 GiB; every other service, and every service on macOS, starts at 3 GiB for both. On Linux, give a local Docker container its own name with `request: { INSTANCE: name }` and `docker run --name "$INSTANCE" --memory "$FASTGATE_MEMORY" …`. For Compose use that name as its project. The project label also covers custom container names. fastgate samples the service's working memory, excluding clean file cache that Linux can drop.

Before ten measured runs, the queue reserves 3 GiB (or the full hard limit after a remembered memory kill). Each run or gate that uses the service contributes one peak, even when filtered, partly reused, failed or stopped. All worktrees of the project share the daily high for that service. The queue keeps the last seven UTC days with use. Days off leave the history unchanged.

From the next run, the queue reserves the highest of those daily peaks plus a quarter, rounded up to MiB, with a 256 MiB minimum and the hard limit as the maximum. For example, after ten runs peaking at 240 MiB the queue reserves 300 MiB. If a filtered run reaches 800 MiB, the next reservation rises to 1000 MiB. That peak drops out after seven later days with use. The service can still grow to its hard limit, and the queue counts any extra use before admitting more work. If several services grow past their reservations at once and free memory falls below the reserve floor, the queue stops the newest run and checks again. A memory kill counts the limit it hit toward that day’s peak and restarts the ten-run count.

An explicit `resources.container-memory` in the home file keeps the full reservation. A remote engine, a service without a generated name or a container without a readable local memory limit cannot teach fastgate a smaller reservation.

**Hold the service to it:** hand `$FASTGATE_MEMORY` on, as `docker run --memory "$FASTGATE_MEMORY"` or `mem_limit: ${FASTGATE_MEMORY}` in a Compose file. Else a server that grows takes the memory of the tests. Data in `tmpfs` counts too.

**Set no second limit inside the service,** such as `size=2g` on its `tmpfs`. The smaller one of two limits fills first, and fastgate doesn't see it: the service then fails when many tests run together, although fastgate gave it more memory, and passes when they run one by one. With `$FASTGATE_MEMORY` as the only limit, a server that runs out is killed for memory, and its next start gets twice as much. An older copy of `pg.sh` has such a limit, `size=${PG_DATA_SIZE:-2g}`: compare yours with `templates/scripts/pg.sh`.

When Linux kills a server for memory, a test is red for no fault of its own. A script says so with a line that holds the words `killed for memory`. fastgate knows these words, names the cause, keeps no pass, and remembers the kill so the next start of that service gets twice as much memory (up to a quarter of the machine's memory). `pg.sh` does it, and also reports `PG_DATA_SIZE` and `at-once` when its `/data` folder fills up.

## Docker and Compose

- **Take the name from `request`** and give it to each command: `docker run --name "$STACK"`, `docker compose -p "{STACK}"`. A Compose command without `-p` gives a warning, because two worktrees would share the stack.
- **Take the port from `request`** too, and open it only on this computer: `127.0.0.1:${CACHE_PORT}:6379`.
- **A Compose file for the tests**, not the one for development. That one often has fixed ports, a `container_name`, named volumes and a `restart`.
- **`up --detach --wait`**, with a `healthcheck` in the file, waits until the service works. A short `start_interval` makes this fast.
- **`COMPOSE_DISABLE_ENV_FILE: "1"`** in `env`, else Compose reads the `.env` beside the file.
- **Data in `tmpfs`**, so nothing waits for a disk and no volume is left behind. End it with `down --volumes`, or `docker rm --force --volumes`.
- **Name in `reads` what the Compose file leads to:** each file that it includes or mounts, a Dockerfile. The file itself counts when a command names it with `-f`.
- **Pin the image**, such as `redis:8.6.10-alpine`. A tag such as `redis:8` is another image after the next pull, and fastgate does not see that.
- Start a container without `--rm`, so that a server that died can still be asked why.

## On a Mac

The same config works. A service starts, stays on between runs, gives each test its copy and ends by its `cleanup`, as on Linux. With Docker Desktop `pg.sh` needs no change.

After a crash or `kill -9` of fastgate, the tests of that run go on for a while. The next command that needs a service, or `fastgate resources gc`, ends them and then runs the `cleanup` that is still open. It never does so while a command of the killed run can still use the service. One case is not seen: a program that detaches itself completely, as a daemon does with a double fork. When it can't end one, `gc` exits 3 and gives its process ID, and a starting run warns with the same line: wait for it or end it, then run `fastgate resources gc` again. When it can't tell whether that run has ended, `gc` exits 3 with the reason.

What is different:

- `fastgate gate` and `fastgate merge` run under the same policed hard memory budget as `fastgate run`, with no soft memory limit. A run or gate stopped at its memory budget retries once (`FG8038`), as on Linux.
- fastgate can't see how much memory a container uses, so each service keeps its full limit in the queue. Lower `resources.container-memory` when that is too much for the Mac (ask the user). Docker Desktop's own memory limit must hold the servers too.
- A program with `background: true` can't have a `refresh` with a `cleanup`. fastgate refuses it before anything starts (`FG6024`). Start the service with `run` and `cleanup` instead.
- `pg.sh` uses `psql` in the container when the Mac has none. That is slower. `brew install libpq` brings one, and its folder must stand on `PATH`.

## PostgreSQL

`templates/scripts/pg.sh` holds what PostgreSQL needs in tests: data in memory, no waiting for a disk, and fresh databases as copies of a migrated one, which takes milliseconds. It is faster with `psql` on the computer, because the one in the container starts slower. The comment at its top names its words and settings.

1. Copy `database.yaml` and `pg.sh`. Set `PG_IMAGE` to the image that production runs.
2. Put your migrations in place of `migrations`, in `run` and in `reads`. Another tool than plain `.sql` files works too: `[sqlx, migrate, run]`, with `DATABASE_URL` in its environment. For a schema, write two commands: `[sh, .fastgate/scripts/pg.sh, schema, app]`, then `[env, "DATABASE_URL={DATABASE_URL}?options=-c%20search_path%3Dapp", sqlx, migrate, run]`.
3. `seed` ends the preparation: the data as it is then goes into every copy. Name files after it to load them first.
4. A Rust group writes `refresh: each-test`, and each test gets its own `DATABASE_URL`.

- **The login of a copy is a plain one**, `tests`. It owns the copy and everything in it, and it can't make databases or roles. So a test for missing rights means something. The migrations run as a superuser, so they may make extensions.
- **pytest, Vitest, Jest and Bun:** a fixture makes a database for each test, with the login that may do so. Export `ADMIN_URL`, as `database.yaml` does, and write `env: { DATABASE_URL: "{ADMIN_URL}" }` in the group. The statement is `create database <name> template start_data owner tests`.
- **pytest with workers** (`split: false` and `--numprocesses`): all workers get the same variables, so a fixture makes a database for each worker, once. Its name holds a part that nobody else has, because other runs use the same server.

  ```yaml
  # .fastgate/boundaries/api.yaml
  paths: [services/api/**]
  language: python
  test:
    unit:
      split: false
      flags: [--numprocesses=auto]
      resources: [database.postgres]
      env: { DATABASE_URL: "{ADMIN_URL}" }
  ```

  ```python
  # conftest.py
  @pytest.fixture(scope="session")
  def database_url():
      admin = os.environ["DATABASE_URL"]
      name = f"test_{os.environ.get('PYTEST_XDIST_WORKER', 'main')}_{uuid.uuid4().hex}"
      with psycopg.connect(admin, autocommit=True) as server:
          server.execute(f"create database {name} template start_data owner tests")
          yield f"{admin.rsplit('/', 1)[0]}/{name}"
          server.execute(f"drop database {name} with (force)")
  ```
- **Connections:** `at-once` times the connections of one test must fit `max_connections`, with some to spare, because PostgreSQL keeps three for superusers. `PG_COPY_CONNECTIONS` limits one copy, so a test that opens too many fails by itself.
- The script is yours once it is copied. Change it where the project needs it.

## When a service fails

| You see | Do |
|---|---|
| a command of the service failed | the message shows its last lines. Mostly an image or a tool is missing, or a variable of your shell that the command does not get |
| it works for you and not in fastgate | the same: name the variable in `checks.variables.keep`, or set it in `env` |
| a name in `export` has no value | no command wrote it to `$FASTGATE_ENV`, or with `several` it wrote to the file without a number |
| a test sees another test's data | the group has no `refresh` |
| "killed for memory" | the next start automatically gets twice as much memory (up to a quarter of the machine's memory). To raise it further, raise `resources.container-memory` (ask the user, because it is a setting of the computer) or let the service need less |
| "data folder /data (...) is full" | take `PG_DATA_SIZE` out of the service's `env`. Without it only the server's memory limits the data, and a server killed for memory gets twice as much at its next start. Lower `at-once` only when that is not enough |
| a service starts anew in every run | `ready` fails. Run it by hand, with the values that `fastgate resources status` shows |
| something stays on after a crash | `fastgate resources status`, then `fastgate resources gc` |
