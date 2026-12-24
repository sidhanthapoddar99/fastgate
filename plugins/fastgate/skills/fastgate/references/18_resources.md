# Resources: the services, databases and files a test needs

A resource is anything a test needs that has a state of its own: a container, a Compose stack, a database, a mock API, a local server or a writable folder. You describe it once, in one YAML file of plain commands. fastgate starts it for a test that must run, gives the test its address, stops it afterwards, and counts it in the pass. An unchanged test reuses its pass and starts nothing.

- Use a `command` target, including `per-file`, native `rust` cases or a `pytest` target with `split = false`. Other launch shapes stop with FG6024 before pass lookup.
- A `[database.<name>]` table keeps working. Leave the targets that a project already has on it (`02_config.md` § A fresh database for each case). `fastgate config migrate --databases` previews a table as a resource file and writes nothing.
- `container-images` stays for tests that start their own containers, such as Testcontainers (`04_reuse.md` § Containers).
- Resources need Linux with systemd, or macOS. On macOS use only files or a server that fastgate supervises (`background: true`), with `stop: []`: a `stop` or `release` command stops with FG6024 before anything starts. On Windows, and on Linux without systemd, every resource stops with FG8011.

## Start from a recipe

Copy the files of the nearest recipe from this skill's `recipes/` folder into the project, then change the names, the image and the commands.

| You need | Copy to `.fastgate/resources/` | Copy to `.fastgate/resources/scripts/` | See |
|---|---|---|---|
| one container for each test | `docker.yaml` | `docker.sh` | § Docker |
| a stack from a Compose file written for tests | `compose.yaml`, and `compose-files/compose.test.yaml` to the root | `docker.sh` | § Compose |
| the project's own Compose file, changed for tests | `compose-modifier.yaml`, and `compose-files/compose.modifier.yaml` to the root | `docker.sh` | § Compose |
| PostgreSQL: one warm server, a fresh migrated copy for each test | `postgres.yaml` | `postgres.sh` | § PostgreSQL |
| PostgreSQL for a runner that starts its own workers | `postgres-workers.yaml` | `postgres.sh` | § PostgreSQL |
| a server program without Docker | the example below | | § A resource file |
| a prepared file, such as a SQLite database | the example below | | § Prepare once |

Then name the resource in the boundary or the target, run `fastgate check`, and commit the files, because no pass is reused before that. Set `[general] min-version = "0.5.2"`, because the recipes set `memory`, or `"0.5.0"` for a file without it. An older fastgate then names the version it lacks.

## A resource file

The project here has a mail server with a `wait` command. fastgate runs the server beside the test and ends it afterwards, so there is nothing to stop.

```yaml
# .fastgate/resources/orders/mail.yaml
inputs: [bin/mail, "fixtures/mail/*.json"]
identity:
  run: [bin/mail, version]
start:
  - run: [bin/mail, serve, --dir, "{dir}", --port, "{port}"]
    env: { MODE: test }
    background: true
ready:
  - run: [bin/mail, wait, --port, "{port}", --write, "{output}"]
stop: []
```

```toml
# .fastgate/boundaries/orders.toml
paths = ["orders/**"]
resources = ["mail"] # every test target of this boundary

[target.api]
runner = "command"
command = ["pytest", "orders/api"]

[target.unit]
runner = "command"
command = ["pytest", "orders/unit"]
resources = [] # this one needs none
```

- The file's name is the resource's name, so `orders/mail.yaml` gives `mail`. Folders only group files, so a name must be unique across them, also when case is ignored. Use letters, digits, `_` and `-`, and start with a letter or a digit. The ending is `.yaml`. A link, an include and a local override are refused. So is any other file in `.fastgate/resources/`, which stops every command that reads the config: put helper scripts in `.fastgate/resources/scripts/`.
- A target's `resources` replaces its boundary's list. `uses` brings no resources along. A `parts` target takes no list, and each of its parts keeps its own.
- The file is YAML 1.2, so `on` and `no` are text. Quote a glob that starts with `*`, and quote `"3600"` and `"true"` in a command, because each word must be text. Anchors, aliases, doubled keys and unknown keys are errors that name the line.
- `fastgate config explain api resources` shows where a target's list comes from. `fastgate config schema --resource` prints the schema for an editor.

| Key | Holds |
|---|---|
| `inputs` | required: every project file the commands read, as globs from the project's root. `[]` when there is none (§ Inputs and identity) |
| `identity` | a read-only command whose one line of output names what lies outside the project, such as an image's ID or a tool's version |
| `prepare` | commands that run once for all tests: make files, or start a service to keep (§ Prepare once, § Keep a service warm) |
| `release` | commands that end the kept service. With it, `prepare` starts a service |
| `start` | required: commands that make one copy ready for a test |
| `ready` | commands that end only once the copy works. They may also pass values to the test |
| `stop` | required: commands that remove the copy. `[]` when it is only files and a supervised server |
| `share` | `per-worker`, the default: each test gets a copy of its own. `run`: one copy for the whole run |
| `copies` | how many copies one test command gets at once, for a runner that starts its own workers |
| `max-copies` | the most copies of one warm service, over every run on the machine |
| `memory` | what each copy, or a warm service with all its copies, may use, such as `768MiB`. fastgate reserves it (§ Memory) |
| `cache: never` | always prepare again and store no pass |

Each command is `run`, a list with the program first, and may have an `env` map. The program's name is fixed text, with no placeholder in it. `background: true` goes only on the last `start` command and needs a `ready` command.

## The lifecycle

| Step | Runs | How often |
|---|---|---|
| `prepare` | before the first copy | once, until an input, a tool or the identity changes |
| `start` | in order, for one copy | for each test command that must run |
| `ready` | after `start` | the same. For a warm service also before each later use |
| the test | with the exported values in its environment | |
| `stop` | after the test and every process it started has ended, also after a failure or a cancelled run | for each copy that began to start |
| `release` | once no copy is left: the next run that uses a resource ends a service that sat unused for 30 minutes, and the queue ends it sooner when it needs the memory | once for each kept service |

`prepare`, `start` and `ready` count toward the target's `timeout`. `identity` has 10 seconds, and each resource's `stop` has 60. A failed `start` is not tried again. A failed `ready` or `stop` means no pass.

## Values a command gets

Commands run from the project's root. Write a value as `{name}` in an argument or in `env`. In shell code use the variable, because a placeholder inside `sh -c` text is refused.

| Placeholder | Variable | Value |
|---|---|---|
| `{id}` | `FASTGATE_ID` | this copy's own ID, in lower case. Name and label everything with it |
| `{dir}` | `FASTGATE_DIR` | this copy's private folder. fastgate removes it at the end |
| `{port}` | `FASTGATE_PORT` | a port that was free a moment ago. Another program may take it, so let Docker choose its own, and have `ready` prove that the right server answers |
| `{output}` | `FASTGATE_ENV` | the file that takes values for the test. Not in `stop`, `release` or a background command |
| `{identity}` | `FASTGATE_IDENTITY` | what `identity` printed |
| `{prepared}` | `FASTGATE_PREPARED` | the folder that `prepare` filled |
| `{generation}` | `FASTGATE_GENERATION` | the kept service's ID, when there is a `release` |
| `{memory}` | `FASTGATE_MEMORY` | the file's `memory` in bytes, only when it sets the key. Hold the service to it |
| | `FASTGATE_COPY`, `FASTGATE_COPIES` | this copy's number from 0, and how many there are |
| | `FASTGATE_CASE` | in a private copy's `start`, `ready` and `stop`, the Rust test name, checkout-relative file or whole target name. Recovery uses the saved name |
| | `FASTGATE_OWNER_PID`, `FASTGATE_OWNER_BIRTH` | the process that owns the copy, and when it started |

- Write `{{` and `}}` for a brace of your own. So Docker's `{{.Id}}` is `"{{{{.Id}}}}"`.
- In `prepare` and `release` of a warm service, `{id}`, `{dir}` and `{port}` are the service's. In `start`, `ready` and `stop` they are the copy's. In a `prepare` with no `release` only `{prepared}`, `{identity}` and `{memory}` exist.
- To pass a value on, write `NAME=value` lines to the file in `$FASTGATE_ENV`, at most 64 KiB. Later `start` and `ready` commands of the copy see them, and so does the test. Lines from a warm `prepare` reach only later `prepare` commands, so an administrator's password stays away from the tests.
- A name that is given twice, or starts with `FASTGATE_`, stops the test. Give a secret a name that says so, such as `MAIL_TOKEN`, so fastgate hides its value in the logs.
- `stop` sees no exported values. Save what it needs in `$FASTGATE_DIR`.
- Commands inherit only `PATH`, `HOME`, the user's name, `TMPDIR`, the language and the time zone. `DOCKER_HOST`, `DATABASE_URL` or `COMPOSE_FILE` from your shell never arrive, so a resource cannot reach a development service that way. Set what a command needs in its `env`. Docker still uses the context that `~/.docker` selects, so check that it is this machine.

## Inputs and identity: what a pass trusts

A pass counts the resource file, every file under `inputs`, everything in `.fastgate/resources/scripts/`, the tools, and the identity. When one of them changes, `prepare` and every test that uses the resource run again.

- fastgate cannot see which files a command opens. A file you leave out can change while an old pass still stands, so list each one: the server's program, fixtures, migrations, each Compose file, and each file that those name.
- fastgate adds a file that a command names as an argument, also after a flag such as `-f` and inside `sh -c`, and `fastgate check` warns with FG2062. Add it to `inputs`, because the warning means the list is not complete.
- For anything outside the project, write an `identity`, and bind `{identity}` in `start` where the tool takes it. When the command fails or prints more than one line, nothing is reused, and a command that binds `{identity}` never starts.
- A download with no fixed version needs `cache: never`. fastgate notices `curl`, `git clone` and `docker run` with no digest or identity, and then stores no pass. It does not notice `docker compose up` (§ Images that move).
- fastgate does not see a container that a test starts from its own code, resource or not. Such a test keeps its pass although the image changed. Let the resource own the container and give the test the address, or name the images in the target's `container-images` (`04_reuse.md` § Containers).

## Call tools directly

- Run `docker`, `sqlx` or the server itself. Never go through a task runner or the project's own command wrapper, because it reads files that fastgate cannot see, and it can reach a development service.
- Never read `.env`, and never pass it to a tool. It holds a person's settings and passwords, and a test that reads it may write to a real database. Put the few values a test stack needs in `env`, as plain test values.
- Put a small helper script in `.fastgate/resources/scripts/`. Every resource counts every file there, so one helper may call another. An edit there prepares and tests everything again, so keep other files out. A script elsewhere gives FG2062: move it, or list everything it reads.
- When a shell or a wrapper hides a program or a file, name that file in `inputs`.

## One copy, several copies, or one for the run

- **One for each test** is the default, and right for anything a test writes to.
- **`share: run`** gives every test of the run the same copy. Use it only for a service that nobody changes, or that keeps its clients apart, such as a read-only catalog. fastgate does not undo what one test writes before the next one reads. Each run still starts a new copy.
- **`copies: <n>`** starts `n` private copies before one test command, for a runner that starts its own workers. It needs `share: per-worker` and a `ready` command. The count is exact, on every machine: each copy needs its memory, and its process shares the threads that the target gets. Keep it when changing the width would change which tests run.
- **`copies: { min: 2, max: 9 }`** lets a whole pytest suite use one to eight xdist workers and a controller. Use it when all widths test the same thing.

With `copies` above 1, the last `ready` command of the last copy gets `FASTGATE_MANIFEST`, a JSON array of what each copy exported, in order. Only what that command writes reaches the test. This gives a controller and two workers a folder each:

```yaml
# .fastgate/resources/scratch.yaml, for a pytest target with two workers
inputs: []
copies: 3
start:
  - run: [sh, -c, 'echo "WORK_DIR=$FASTGATE_DIR" > "$FASTGATE_ENV"']
ready:
  - run: [python3, .fastgate/resources/scripts/dirs.py]
stop: []
```

```python
# .fastgate/resources/scripts/dirs.py
import json, os
from pathlib import Path

if "FASTGATE_MANIFEST" in os.environ:  # only in the last copy
    rows = json.loads(Path(os.environ["FASTGATE_MANIFEST"]).read_text())
    dirs = [row["WORK_DIR"] for row in rows]
    Path(os.environ["FASTGATE_ENV"]).write_text("WORK_DIRS=" + json.dumps(dirs) + "\n")
```

### One private copy for each Rust case or file

A Rust harness case gets its own copy after listing. A `per-file` command gets one after selection. An omitted case gets none. Each retry gets a new copy. Cargo, listing and doctests receive no resource values. A doctest-only target cannot request a resource.

```yaml
# .fastgate/resources/workspace.yaml
inputs: []
start:
  - run: [sh, -c, 'echo "WORK_DIR=$FASTGATE_DIR" > "$FASTGATE_ENV"']
stop: []
```

```toml
# .fastgate/boundaries/storage.toml
paths = ["src/**", "samples/**"]
resources = ["workspace"]

[target.storage-lib]
runner = "rust"
lib = true

[target.samples]
runner = "command"
per-file = { files = ["samples/*.txt"], command = ["check-sample", "{file}"] }
```

The test reads `WORK_DIR`. A setup command can use `"$FASTGATE_CASE"` to choose fixtures for `storage::write` or `samples/empty.txt`. The name can repeat and can contain spaces. Quote it, and use `FASTGATE_ID` for ownership. A shared service has no case name.

Keep `copies` at one for these targets. Several cases run at once, as far as the threads and the memory of the run go. Without `release` each of them needs the file's `memory`, else the global `container-memory`, and 1.5 GiB for a Rust case or 1 GiB for a file, and all copies together take at most half of the run's memory. So write in `memory` what the service really needs: too large a number leaves fewer cases side by side. A run starts as soon as one case of each target fits. Set `parallel = false` when the service cannot run twice, for example because it needs one fixed port. A warm resource charges the generation once. Its `max-copies` can further reduce concurrency. A failed stop prevents new cases on that target and withholds the pass.

### One pytest suite with its own workers

Use the `scratch` resource above when the project starts two local pytest-xdist workers. The controller uses row zero. The workers use rows one and two. For a fixed batch, set the exact worker count so fastgate can check it against the number of copies.

```toml
# .fastgate/boundaries/billing.toml
paths = ["tests/**"]
resources = ["scratch"]

[target.billing-tests]
runner = "pytest"
split = false
args = ["--numprocesses=2"]
```

```python
# tests/conftest.py
import json
import os
from pathlib import Path

import pytest

@pytest.fixture
def private_dir(worker_id):
    paths = json.loads(os.environ["WORK_DIRS"])
    index = 0 if worker_id == "master" else 1 + int(worker_id[2:])
    return Path(paths[index])
```

Run the whole suite for a batch. Omit case filters and skip lists because the xdist controller delegates collection to its workers. A fixed batch needs enough memory for all its processes. If the grant falls short, fastgate stops before the first copy. On fewer threads than processes the batch still runs, and takes longer. Every private resource needs one copy per worker plus one for the controller. A read-only service with `share: run` can serve the whole batch. Keep selectors like `-k`, extra paths, pool limits and worker restarts out of both `args` and pytest addopts. Fastgate checks the effective settings before dispatch. It clears inherited xdist roles and disables worker replacement because a replacement has no clean copy. For a single pytest process use one copy and omit xdist. A single process can run filtered cases.

The suite gets the published values after Python discovery. A resource publishing a database connection replaces inherited database settings, including libpq options. Keep the existing database controller and a resource pool on separate targets. Keep the built-in Python, unittest and doctest collectors enabled. Leave discovery patterns and binding hooks in the project. Give local test paths directly. Omit `--pyargs` because an installed package can have the same name as a folder. An override that narrows collection or disables the hook can leave tests out or send workers to the controller’s database. Fastgate rejects those overrides and xdist’s loop-on-failure mode. A failed or interrupted pytest process ends its batch, even when a worker dies after the last passing test. Fastgate will not run more files against its changed state.

### Let the worker count fit the grant

To run the same billing tests on small and large machines, change the `copies` line in `scratch.yaml` to `copies: { min: 2, max: 9 }`. Keep the same scripts and replace the target in `billing.toml` with this one.

```toml
[target.billing-tests]
runner = "pytest"
split = false
```

Both `min` and `max` include the controller. Set `min` to at least 2 and `max` to the same number or higher. The suite takes the threads the run gets, up to `max`. Omit `-n` and `--numprocesses` everywhere, including pytest addopts. Use one private resource with a `ready` step. It cannot set `release` or `max-copies`. Other resources on this target must use `share: run`.

Before startup, fastgate chooses the count once from the threads the target gets and the granted memory. Beside other targets the suite gets the part of the threads that its work is of all the work, as every test target does. It never waits for more than half of the workers it could have, and never starts on fewer than `min` allows. It keeps that number to its end. A machine with fewer threads than `min` asks for runs the smallest number of workers on the threads it has. A fixed number, `copies: 3`, waits for no more than half of its threads. Each copy needs the file's `memory`, else the global `container-memory`, plus 1 GiB for Python. With 12 GiB available to the pool, 3 GiB per copy for the service and two worker threads, `FASTGATE_COPIES` is 3. The controller uses row zero and the two workers use rows one and two. Read the actual rows in `FASTGATE_MANIFEST` in the last ready step. Stop uses the same count even after a crash.

A change to either bound runs the suite again. A different grant alone can reuse a pass without starting copies.

## Prepare once

Use `prepare` for files that take long to make. fastgate keeps the folder and gives it to later runs, also in other worktrees of the repository, until something they were made from changes.

```yaml
# .fastgate/resources/orders/seed.yaml
inputs: [fixtures/orders.sql]
identity:
  run: [sqlite3, -version]
prepare:
  - run: [sqlite3, "{prepared}/seed.db", ".read fixtures/orders.sql"]
start:
  - run: [cp, "{prepared}/seed.db", "{dir}/orders.db"]
  - run: [sh, -c, 'echo "ORDERS_DB=$FASTGATE_DIR/orders.db" > "$FASTGATE_ENV"']
stop: []
```

Write ordinary files and folders only under `{prepared}`, and no links. Leave nothing running. `run --no-cache` runs the tests again and still uses the prepared files. `cache: never` on the resource makes them again too.

## Keep a service warm

Starting a server and running its migrations can take many times longer than the test. Add `release`, and `prepare` may start a service that stays up between runs. Each test then gets a cheap private part of it: a database copied from a template, a bucket, a namespace.

```yaml
# .fastgate/resources/search.yaml
inputs: [bin/search, fixtures/catalog.json]
max-copies: 8
prepare:
  - run: [bin/search, start, --owner, "{generation}", --state, "{prepared}", --port, "{port}"]
  - run: [bin/search, seed, --state, "{prepared}", fixtures/catalog.json]
release:
  - run: [bin/search, stop, --owner, "{generation}", --state, "{prepared}"]
start:
  - run: [bin/search, clone, --state, "{prepared}", --name, "{id}", --write, "{output}"]
ready:
  - run: [bin/search, check, --owner, "{generation}", --state, "{prepared}"]
stop:
  - run: [bin/search, drop, --state, "{prepared}", --name, "{id}"]
```

- A warm service needs `prepare`, `ready` and `release`, none of them empty.
- **Ready before reuse.** fastgate runs `ready` after `prepare`, and again before any later run borrows the service. In that check there is no copy, so `FASTGATE_COPY` is not set. Make `ready` prove then that this very service answers and holds its data, and let it change nothing.
- When the check fails, fastgate lends the service to no one else, waits for its copies to stop, releases it and prepares once more. A second failure fails the run.
- Set `max-copies` to what the server can hold, such as its connection limit divided by one copy's connections. A run waits until all its copies fit. It must be at least `copies`.
- `release` must work twice, after a half-finished `prepare`, and when the service is already gone. Keep it small, because it gets one thread and at most 256 MiB. fastgate saves the command and its files when the service starts, so a later edit cannot change how the old one ends.
- A warm copy runs `stop` with the same saved files as `release`. For example, after a crash you can edit a migration and rerun. The old copy still stops with its original files. If cleanup itself is interrupted, the next run checks that the helper is gone before trying again.
- Give the service a time limit of its own, because fastgate cannot stop one whose record was deleted.

## Stop only what you started

`stop` and `release` delete things, so they must hit the right ones.

- Name and label everything with `{id}` or `{generation}`, and find it again by that label. A port, a tag or a name such as `test-db` can belong to someone else by then.
- Make `stop` safe to run twice and after a `start` that broke off halfway. When it cannot tell whether something is still there, let it fail. A failed `stop` keeps the resource on the list, and that is right.
- `stop` runs in a private copy of the resource's input files, so it sees no other project file. Use relative paths. An absolute path outside the project, `{dir}` and `{prepared}` is refused, even `/dev/null` as an argument.
- `stop` and `release` start the programs that were found when the resource started. A program can come from a version manager, such as mise or pyenv, or from a virtualenv in the project. Write the full path of the system's program, such as `/usr/bin/python3`, when a step gives each copy a `HOME` or a manager's variable of its own, such as `HOME: "{dir}"`, because then nobody can tell which version the manager picks.
- A script that `stop` starts looks for its own programs inside the private copy. When a version manager chooses them, list its version file, such as `.tool-versions`, under `inputs`, because the copy holds only those files.
- `fastgate resources status` lists what fastgate still holds. `fastgate resources gc` tries again what failed and releases warm services that no test uses. For a resource without a warm service, restore the original files first if it reports an input change (`03_commands.md` § Inspect external resources).

## Memory

Say in the resource's file how much memory its service may use. fastgate reserves that for each private copy, and once for a warm service with all its copies:

```yaml
memory: 768MiB # a size in KiB, MiB, GiB or TiB
start:
  - run: [docker, run, --detach, --name, "fg-{id}", --memory, "{memory}", --memory-swap, "{memory}", "{identity}"]
```

- **Hold the service to it.** fastgate cannot limit what Docker runs, so pass the size on: `{memory}` in a command, or `FASTGATE_MEMORY` in its environment, both in bytes. Every command of the resource gets them, and only in a file that sets the key.
- **Take the size from a measured peak**, with some room: `docker stats`, or `memory.peak` of the container after a whole run. A `tmpfs` counts too. Too small gets the service killed. Too large takes memory from the tests, so fewer pytest workers and fewer runs fit beside it.
- **The file needs `min-version = "0.5.2"`** under `[general]`, because an older fastgate stops on the key.
- A changed size starts a new warm service and reruns the targets that use it.
- Without the key, the resource reserves the global `container-memory`, 1 GiB unless the user changed it. A service that may use more than that can fill the machine. Ask the user before you change the machine's setting, which changes the pass of every target with a resource that sets no `memory`:

```toml
# the global config
[resources]
container-memory = "512MiB"
```

A run waits until its containers fit beside a runner that can do something (`06_queue-and-status.md` § How memory is asked for).

"container resources leave no room for the runner" means that the copies' reserve takes the run's whole memory. Lower `memory` in the largest file to what its service needs, or its `copies`. Services of `share: run` that do not all fit take turns: fastgate runs their targets one after another, so that a build job and a test case still fit.

**A service killed for memory** fails the target it served, with "was killed for memory" and the key to raise, and no pass is stored, even when the tests passed. fastgate sees this by itself for a `background` server. It cannot see into Docker, so a script says it with a line that has the words `killed for memory`, as `docker.sh` and `postgres.sh` do. `docker.sh killed <label>` is that check on its own. The count needs cgroup v2 (every current Linux, and Docker Desktop). With cgroup v1, or a rootless Docker that may not limit memory, only Docker's own answer is left, and it can come too late. Six rules for a script of your own:

- Ask the kernel's count, the line `oom_kill` in `/sys/fs/cgroup/memory.events` inside the container, before you remove it. Docker's `{{.State.OOMKilled}}` turns `true` only a moment after the kill, so a quick `stop` misses it. Ask Docker only for a container that no longer runs.
- That count grows for as long as the server lives. For a server that is kept between runs, note it when you make a copy and compare at the end of the copy, also when the server still answers. An old kill then blames no later run.
- Docker clears both when it restarts a container. Set `restart: "no"`, or ask `docker events` for an `oom`, as `docker.sh` does. A restart alone does not mean a kill.
- Start the container without `--rm`, or nothing is left to ask.
- A `prepare`, `start` or `ready` that failed because of it prints the line and exits with an error.
- A `stop` or `release` prints the line, still removes the container, and exits 0. An error there means "not removed", and fastgate would keep the resource reserved.

On macOS no copy has a limit of its own. The queue still holds each copy's memory, but the copies and the test share the run's memory, so a server that grows takes it from the test. A run killed with SIGKILL leaves its private folders behind on macOS, and no later run removes them.

## Docker

`recipes/docker.yaml` starts one Redis container for each test with `docker run`, waits for it, and passes `REDIS_URL`. For another server, keep these parts:

- `--publish 127.0.0.1::6379`, with no host port: Docker picks a free one, and only this machine can reach it. `docker.sh export` reads it back and writes it where `%p` stands.
- `--tmpfs` over the folder the image keeps its data in. Without it many images make a volume on disk for each start.
- `--name` and `--label` with `{id}`, so runs in several worktrees never meet, and `stop` finds its own container.
- `"{identity}"` as the image, and `--pull never`: the container runs exactly the image that the pass counts.
- `timeout 3600` before the server, as its own time limit. The image must have `timeout`, as the Alpine and Debian ones do. Make it longer than the target's `timeout`.

## Compose

`recipes/compose.yaml` runs a Compose file written for tests, and `recipes/compose-modifier.yaml` runs the project's own `compose.yaml` with a second file that changes it. Each test gets a stack of its own under the project name `fg-{id}`. Never start, stop or reuse a developer's stack.

- **Every file in `inputs`.** List each file after `--file`, and each file they name: an `include`, an `extends`, a mounted config. fastgate finds the ones on the command line, not the ones inside. `start`, `stop` and `identity` must name the same Compose files in the same order.
- **No `.env`.** Compose reads `.env` beside the file by itself. `COMPOSE_DISABLE_ENV_FILE: "1"` in the `env` of each step that reads the files stops that. If the files use a variable such as `${PASSWORD:?}`, give a test value in the same `env`.
- **A random port on loopback.** Write `ports: ["127.0.0.1::6379"]`. `docker compose port` reads the Compose files again, so `docker.sh export` finds the container by its label.
- **Memory, not volumes.** Put data in `tmpfs`. A named volume with a fixed `name:` is shared by every stack, and its data outlives the run.
- **A healthcheck for each service**, because `up --wait` waits for that. A short `start_interval` makes the start fast.

A modifier must take back what a development file sets. Compose *adds* a second file's lists to the first one's, so a new `ports` list alone leaves the old fixed port open:

| In the development file | In the modifier |
|---|---|
| `ports: ["6379:6379"]` | `ports: !override ["127.0.0.1::6379"]` |
| `volumes: [cache:/data]` | `volumes: !reset []` and `tmpfs: ["/data:size=64m"]` |
| `container_name: shop-cache` | `container_name: !reset null` |
| `env_file: [.env]` | `env_file: !reset []` |
| `restart: unless-stopped` | `restart: "no"` |

Read the merged stack before you trust it: `COMPOSE_DISABLE_ENV_FILE=1 docker compose -f compose.yaml -f compose.modifier.yaml config`. Look for a fixed port, a named volume, an external network and a mounted folder that a test could write to.

### Images that move

A tag such as `redis:8` names another image after the next pull. `docker compose up` may also pull by itself. The files stay the same, so fastgate would keep an old pass for an image that no longer runs. The recipes prevent it, and a recipe of your own needs the same two parts:

- `identity` prints the ID of every image in the stack (`docker.sh images`), so a new image reruns the tests.
- `up --no-build --pull never` starts only images that are on the machine.

A machine without the image then stops with FG6024, at the `identity` command for `docker.yaml` or at the line of `up` for a stack, with Docker's own words below it. Pull the images once and run again. An image that the stack builds has no fixed ID before the build: drop `--no-build` and `identity`, list the Dockerfile and its whole context in `inputs`, and set `cache: never`, because its base image and its downloads can move too.

## PostgreSQL

`recipes/postgres.yaml` keeps one server warm. It runs the project's migrations once, into a template, and gives each test target a private copy with a login of its own in `DATABASE_URL`. `recipes/postgres-workers.yaml` gives a runner that starts its own workers, such as pytest-xdist, a server for itself and one for each worker. For a whole pytest suite, write a range instead of a fixed count (§ Let the worker count fit the grant), because each server needs memory of its own and a small machine has room for fewer. With `CREATEDB` the script gives a test its address in `DATABASE_URL` and leaves out `PGDATABASE`, because some clients, such as Bun's, follow that variable even when their URL names a database the test created.

1. Copy `postgres.sh` to `.fastgate/resources/scripts/`. The comment at its top explains its commands and settings, such as `SCHEMAS` and `CONNECTIONS`.
2. Replace the `sqlx migrate run` step with the project's own migration command, called directly, and list every file it reads in `inputs`.
3. Pull the image that `identity` names.
4. Set `memory` in the file to what the server needs (§ Memory). It is the server's limit and what the queue reserves, with its data folder, `DATA`, counted in. With `postgres-workers.yaml` that is one server for the runner and one for each worker. A file without `memory` lets each server use 3 GiB while the queue reserves only the global `container-memory`. Such a file may set the limit with `MEMORY` in the `server` step; both together stop with an error.
5. Install `psql` on the machine for speed. A copy and its drop then took 80 ms together on an 8-core server, against 164 ms through `docker exec`, which the script uses otherwise.

## When a resource fails

| What you see | Do |
|---|---|
| "this launch is not yet supported" | use a command, native Rust cases, an unsplit pytest suite or the existing database broker |
| "resource command failed at" a file and line | the target log and the error show the last 15 lines the command printed, including for a private test copy. The usual causes are a missing image or tool, and a variable that a resource command does not inherit. A command that printed nothing shows none, so let your scripts say why they fail |
| "the background resource at" a file and line "exited early" | the same, for a server under `background: true` |
| "the identity command at" a file and line "gave no single line" | usually the image is not pulled or the tool is missing. The lines below it say which |
| "what the command printed is not shown" | a later run or `fastgate resources gc` ran a `stop` or `release`, and no longer knows the secrets this resource published. Run the command yourself |
| "stop must use scripts and inputs inside the project" | an absolute path in `stop`. Use a relative path or `{dir}` |
| the target never reuses its pass | `fastgate why <target>` names the reason. See § Inputs and identity |
| a test sees another test's data | the resource has `share: run`, or a Compose volume has a fixed name |
| memory stays reserved after a crash | `fastgate resources status`, then `fastgate resources gc` |
