# Install fastgate and pin its version

fastgate is one program, `fastgate`, for Linux, macOS and Windows on x86_64 and arm64.

## Install or update it

Use the first command for the latest available release. For a pinned install, set `FASTGATE_VERSION` to the release the project requires before using the second command.

```sh
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --yes
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --version "$FASTGATE_VERSION" --to ~/bin --yes
```

The script checks the file against the release's `SHA256SUMS`, starts it once and only then puts it in `~/.local/bin`, or in the folder after `--to`. A failed install leaves the old program as it was. A release can leave out a system whose build failed, as its notes say; then the script names that release in one line and installs the newest one with a file for the system, while `--version` with such a release fails. On Windows, run it in Git Bash. On Linux it needs glibc 2.28 or newer, so there is no file for a Linux with musl, such as Alpine.

On a terminal without `--yes`, the script offers `fastgate setup`. Setup is a set of pages, one per machine-wide choice: the cores tests may use, whether a run that is alone may use the rest too, the priority of builds and tests, the memory Rust builds may take against the whole machine, the space for stored passes (which can be turned off), the cleanup of old Rust builds by days and copies kept, and the theme. Each page shows the recommended option, fastgate's default, already picked, and has a row for an amount set by hand. Its last page opens the live view. With `--yes`, or with no terminal, the script asks nothing and changes nothing. An agent that installs fastgate for the user passes `--yes` and leaves the choices to the user, because they are the account's to make. The user can run `fastgate setup` at any time. `fastgate setup --json` lists the choices and what is set.

## Update an installed fastgate

Update only when the user asks, because the program is shared by every project and agent on the account.

```sh
fastgate update --check     # says whether a newer release is out; changes nothing
fastgate update             # installs the newest release in the place of this one
fastgate update 0.3.2       # installs that release, also an older one
```

On Windows it installs nothing yet: it exits 0 and names the release's page and the file to download (`update.download` with `--json`). Elsewhere it makes the same checks as the install script, and a failed update leaves the program as it was. When the installed version is the newest, or newer, it exits 0 and changes nothing. It refuses while a run holds or waits for a share of the machine (exit 3). `FASTGATE_RELEASES` names a folder or an address laid out as GitHub's releases, such as a mirror. The update writes only over a file that answers `--version` as a fastgate, and compares the release with the version that file names. When another update replaced the program while this one ran, it says `fastgate at <path> is already <version>; restart it.` when that one is the newest, and refuses with `fastgate at <path> was replaced since this one started; restart it` when the file there is not a fastgate; `update.replaced` is then `true` with `--json`, and `update.have` names the version there. A version older than 0.3.2 has no `fastgate update`: run the install script again.

fastgate looks for a newer release by itself at most once a day, only beside a run that a person started on a terminal and in the live view. A live view notices another version put in its program's place, by its own Install or by `fastgate update` in another shell, and says so under the page's title. From 0.6.2 it then restarts into it by itself, once the user has pressed no key and moved no mouse for 10 seconds, no box or text field is open, and no export, install or save is under way. `R` restarts it at once, except while such an export, install or save still runs: the view then says which; an older view waits for `R`. The new program takes the place of the view with the same arguments, folder and terminal, and opens on the same page, row and run, so a view kept open in a tmux or herdr pane gets the new version without a new pane. On Windows it says to quit and open the view again. An agent's run never looks and never prints the line. `check-updates = false` under `[general]` in the home's `fastgate.toml` turns it off. A project's file cannot set it.

## After an update from 0.2 to 0.3

0.3 changes the config, so a project set up under 0.2 needs these steps once:

1. A 0.2 config has no boundaries, so 0.3 stops with FG2047 and names what to add. Give each boundary a file, `.fastgate/boundaries/<name>.toml`, with its `paths` and the targets that test it. `fastgate help config-files` shows the shape, and `02_config.md` § Boundaries, filters and warnings has the rules.
2. A reads table (`.fastgate/reads.toml`) adds inputs and never narrows a pass inside its boundary. Where 0.2 kept a pass across an edit to a file no test imports, 0.3 runs the tests again. Split the boundary to keep such edits apart.
3. Run each target twice, with no edit between, and read the warnings. A pass in 0.3 rests on two looks at the files a target counts, so a run that writes a counted file stores no pass. FG6038, FG6042 and FG2048 suggest changes to `rewrites`, `.fastignore`, `include` or `reads`. Commit the line only after you checked what it claims, as `04_reuse.md` § What counts as a change says, because each line makes fastgate count less or trust a write.
4. The second run reuses the pass when every line is in place. A project whose tests clash with each other may need a third run, because fastgate learns clashing suites as they collide.

## After an update to 0.3.3

0.3.3 changes where a project's config lives and reads nothing of the older layout: it stops with FG2057 and exit 2. Run `fastgate config migrate` once in the project, then `fastgate check`, and commit the files. `02_config.md` § A project with the older layout says what it does. An older fastgate cannot read the new files, so update every machine and CI job that tests the project first.

## After an update to 0.4.2

Projects using `.fastgate/.fastignore`, `[cache] exclude` or `include-ignored` must migrate. Until then 0.4.2 stops with FG2057 and exit 2. Update every machine and CI runner before committing the conversion.

1. Run `fastgate config migrate --dry-run`. Review the paths, especially bare names that match at any depth.
2. Run `fastgate config migrate`, then `fastgate check` and `fastgate config migrate --check`. Commit the new rules, the TOML changes and the removal of the old files together. A 0.4.2 conversion writes `min-version = "0.4.2"` unless a higher minimum already applies.
3. For any TypeScript project, run `fastgate why <unit>` to check whether a `tsc` unit now uses `bun check`. See `02_config.md` § TypeScript: bun check or tsc for the fallback rules and how to keep tsc.

## After an update to 0.4.3

A project whose `min-version` is below 0.4.2 stops with FG2060 and exit 2. Run `fastgate config migrate`, which converts anything old and raises `min-version`, then `fastgate check`, and commit. A project already in the 0.4.2 layout only gets the raise.

A database case may hold 16 connections on every machine, set by `connections-per-case` on `[database.<name>]`. Before 0.4.3 the limit grew on a narrow machine, so a case that passed there may now fail with FG7022, which names the key. Raise it for the cases that need more, or give them their own `[database.<name>]` table; tables that differ only in `connections-per-case` share one server and one template.

The test database server is replaced once on its first use after the update, because its log lines changed. A run that starts it waits for the new server; nothing else is needed.

Two limits of 0.4.3 stop the consumers of shared preparation steps with FG6025, though nothing is wrong:

- An image that `container-images` or a `[database]` names and that is missing from the machine. Pull the images first (`docker pull`). Gone in 0.4.4: such a target runs every time and stores nothing, and the other consumers go on.
- A new `.pyc` file in a `__pycache__` folder under a target's declared `**` read, written by a Python program while the consumers wait. Set `PYTHONDONTWRITEBYTECODE=1` for that program. Installed packages in a virtual environment are not affected. Gone in 0.4.4: a `**` read leaves `__pycache__` out.

Three database gaps of 0.4.3 are gone in 0.4.4, so update rather than work around them (`02_config.md` § A fresh database for each case):

- The template's build cannot create an extension that needs a superuser, such as `vector`: it stops with `permission denied to create extension`. From 0.4.4 the build signs in as a superuser, as the project's own image allows, and hands what it made to the copies' owner role. Remove a `SET ROLE NONE` workaround from the migrations then.
- The per-worker URLs of a pytest `worker-urls-env` target set no search path, so a plain query misses the copy's renamed schema. From 0.4.4 each URL sets it. Remove a fixture that runs `SET search_path` to the `test_<hex>` schema then.
- A failed template build shows only its headline, with its cause in `report.json` and the build's log. From 0.4.4 the run's end, `--agent`, `run.log` and `fastgate last` show the build's last lines and its log's path under the error.

## After an update to 0.4.4

0.4.4 keeps the oldest config 0.4.3 reads, 0.4.2, so no migration is needed. These changes can still stop, fail or rerun a run that passed on 0.4.3:

- A target's `container-images` are asked of the engines its own commands name, or Docker when they name none, in the target's own environment. A step's command only adds the engine it names. So a target whose only Podman or nerdctl use is in a step needs Docker to answer for its images, or it runs every time and stores no pass (`04_reuse.md` § Containers).
- A `**` read no longer counts a cache folder such as `__pycache__`. A target that must count compiled bytecode there spells the folder out, as `app/__pycache__/**`.
- A schema `public`, `information_schema` or `pg_*` in a `[database]` stops the config load with FG2013. Rename the schema.
- A shared test database server stops itself once no run has held it for `idle-stop-minutes`, so the first run after a quiet spell waits for a new one. Its image needs `sh` and `psql` for that; without them fastgate warns once at the start, and `fastgate db gc --stop` stops it. 0.4.3 and 0.4.4 never share a server, and each database template builds once again.
- Tests and steps no longer see the caller's git variables, such as `GIT_DIR` from a git hook. Set one in the target's own `env` if a test needs it.
- A program found only in a `PATH` folder fastgate leaves out by name, such as a Python environment called `.env`, stops its target with FG6024. Rename the folder to `.venv`.
- A unit launched by `bun run` or `bun` starts the tool's own file, so a package script named after the tool no longer runs in its place.
- A step's inherited value of a variable its target's `env` sets, such as `PATH` or `PGSERVICE`, counts in the target's key, so a change to it runs the target again. Set the variable in the step's own `env` too when the step should not depend on it.

A known limit of 0.4.4: when a step starts its containers through a helper that names no engine, such as a `start-db` script, and the step's environment reaches another Docker daemon than the target's, fastgate asks for the images only on the target's daemon. A change to the image on the step's daemon alone then keeps the pass. Give the step and the target the same `DOCKER_HOST`, or name the engine in the step's own command.

## After an update to 0.4.5

0.4.5 reads every config 0.4.4 reads and stops no run that passed on 0.4.4. What changes how you work:

- `--filter` repeats. Batch the texts you check into one run, `fastgate run <target> --filter a --filter b`, rather than one run per text, because each run pays its own start, build check and queue wait. Repeat the flag, never a comma list. A text no target of the run takes still stops it with FG6030 and exit 2 (`03_commands.md` § `fastgate run`).
- The live view hides narrowed runs, those given `--filter` or `--case`, at first. `n` or the chip after the project chip shows them.
- `fastgate improve` lists the suggestions the gates found, followed over time. Set one `in-progress` with `fastgate improve set <id> in-progress` when you start on it and `fixed` once your change is in, so the next agent sees where it stands (`07_flaky-and-slow.md`).
- The run store takes steps 16 and 17. The first command after the update fills its summaries from the kept runs once, and the file grows by about 8%. A 0.4.4 on the same machine keeps writing to it.
- The `starter` and `apps-stack` templates run the project's own check command, `scripts/check.sh` in the example. A config copied from an older template keeps its own command; nothing needs changing.

## After an update to 0.5.0

0.5.0 reads every config 0.4.5 reads. Only a project that already has a `.fastgate/resources/` folder can stop. What changes how you work:

- fastgate reads `.fastgate/resources/`. Each file there must be a resource file ending in `.yaml`, except under `scripts/`. Move any other file out.
- Describe what a test needs outside the checkout, such as a container, a Compose stack or a database, as a resource file. Start from a recipe (`18_resources.md`). That page says which targets can use one. For the others keep `[database.<name>]`, or a step with `container-images`.
- Leave each `[database.<name>]` where it is. `fastgate config migrate --databases` only shows how it would look as a resource file. Do not copy its output over the table unless the user asks for the move.
- Set `[general] min-version = "0.5.0"` when you add the first resource file, so an older fastgate stops and names the version it lacks.
- `fastgate resources status` lists the services fastgate still holds, and `fastgate resources gc` cleans up what a killed run left (`03_commands.md` § Inspect external resources). Databases of `[database.<name>]` still use `fastgate db gc`.

## After an update to 0.5.2

0.5.2 checks every project's lockfiles for known vulnerabilities, with no setting and without failing anything. The first runs say `vulnerabilities: unknown` until the lists are here; the download starts by itself after a run's answer, or at once with `fastgate vulnerabilities refresh`. When the user wants a finding to stop the gate, follow the steps in `02_config.md` § Known vulnerabilities.

## Build it from a checkout

The fastgate repository holds the program's Cargo workspace in `fastgate/`. Its `rust-toolchain.toml` pins the Rust version, and rustup installs that version on first use.

```sh
cd <fastgate checkout>/fastgate
cargo build --release --locked     # writes target/release/fastgate
```

Put `target/release/fastgate` on `PATH`, or call it by its full path. Then run `fastgate --version`.

## Pin the version a project expects

Set `min-version` under `[general]` to the release the project's config was written for: the newest release whose keys it uses. An older fastgate exits 2 with FG2035. The setting has no upper limit.

A newer fastgate reads configs written for releases back to the oldest it still reads unchanged, which `fastgate check` shows (`reads configs from 0.4.2 on` for 0.4.3). A config written for an older release stops with FG2060 and exit 2 until `fastgate config migrate` converts it and raises `min-version`. A config with no `min-version` gets one error per key that release no longer reads instead. `02_config.md` § Which version a key needs has the rule.

To hold one exact version, let the project's gate script check it, because a newer fastgate can select or judge differently:

```sh
want=<the version the project accepts>
have=$(fastgate --version --json | jq -r .version)
[ "$have" = "$want" ] || { echo "fastgate $want is required, found $have" >&2; exit 3; }
```

`fastgate --version --json` prints a document with `program` and `version`. Exit 3 is the right refusal, because the gate could not run its checks.

## What the machine needs

| Need | Why | Without it |
|---|---|---|
| On Linux, a user systemd manager of systemd 254 or newer, such as Ubuntu 24.04 or newer, and `busctl` on `PATH` (`busctl --user status org.freedesktop.systemd1` works) | fastgate runs every target in a systemd user scope with swap off, so a build cannot exhaust the machine | exit 3, FG6031. On a CI container with no user systemd, follow `09_wiring.md` § In CI |
| Git | selection reads the changed paths from Git | FG3001 outside a Git work tree, FG3004 when Git fails |
| The project's own tools (cargo, go, bun, uv, the linters) on `PATH` or named by `executable` | fastgate's built-in Rust runner uses the project's Cargo and libtest | the target or unit cannot start: FG6024 or FG9002 |

`fastgate doctor` inspects the machine's fastgate settings, and `fastgate status --machine` shows the `can use` lines for systemd scopes, write accounting and the memory-pressure stop.

## The home

fastgate keeps its state in one folder per machine, `~/.fastgate`, readable by its owner only. Its machine settings file cannot stand in for the project’s `fastgate.toml`. Run `fastgate home init` to create the machine settings if needed. Without the installer, the first run creates the folder. `FASTGATE_HOME` moves it and must be an absolute path. Use one home on a local disk for all runs, because it holds the stored passes, the timings and the memory peaks that the queue plans with. The queue itself is one per account, so runs with two homes still share it. `fastgate help home-folder` lists what it holds, and `fastgate home status` shows its state.

## Uninstall

Ask the user first, because it removes the program and all that fastgate kept for the account.

```sh
fastgate uninstall --dry-run     # what goes, with sizes; removes nothing
fastgate uninstall --yes         # after the user said yes
```

It removes the home, and `~/.fastgate` too when `FASTGATE_HOME` names another, then the machine queue, the scratch and RAM folders runs use, and last the program. `--keep-cache` keeps each home's `cache` folder, whose passes a later install there reuses. It refuses while a run holds or waits for a share of the machine, or while a prepared service of any project is still up (FG1025, exit 3). `fastgate resources gc` releases those services, and names each one that needs the command from another fastgate home. With no terminal it removes nothing without `--yes` (FG1024, exit 2). A project's own `fastgate.toml` and `.fastgate/` stay: delete them in each project that no longer uses fastgate. The list names what else stays, such as another fastgate on `PATH` or a test database container, with how to remove it. Windows cannot remove a running program, so there the list names it to delete afterwards.
