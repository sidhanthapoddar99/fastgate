# Install fastgate and pin its version

fastgate is one program, `fastgate`, for Linux, macOS and Windows on x86_64 and arm64.

## Install or update it

Use the first command for the latest available release. For a pinned install, set `FASTGATE_VERSION` to the release the project requires before using the second command.

```sh
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --yes
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --version "$FASTGATE_VERSION" --to ~/bin --yes
```

The script checks the file against the release's `SHA256SUMS`, starts it once and only then puts it in `~/.local/bin`, or in the folder after `--to`. A failed install leaves the old program as it was. A release can leave out a system whose build failed, as its notes say; then the script names that release in one line and installs the newest one with a file for the system, while `--version` with such a release fails. On Windows, run it in Git Bash. On Linux it needs glibc 2.28 or newer, so there is no file for a Linux with musl, such as Alpine.

On a terminal without `--yes`, the script offers `fastgate setup`: one screen of choices, the live view's theme and a few machine-wide settings, each saying what it does and what it costs, with the recommended option, fastgate's default, already picked. With `--yes`, or with no terminal, it asks nothing and changes nothing. An agent that installs fastgate for the user passes `--yes` and leaves the choices to the user, who can run `fastgate setup` from inside the project once `fastgate.toml` exists. `fastgate setup --json` lists the choices and what is set.

## Build it from a checkout

The fastgate repository holds the program's Cargo workspace in `fastgate/`. Its `rust-toolchain.toml` pins the Rust version, and rustup installs that version on first use.

```sh
cd <fastgate checkout>/fastgate
cargo build --release --locked     # writes target/release/fastgate
```

Put `target/release/fastgate` on `PATH`, or call it by its full path. Then run `fastgate --version`.

## Pin the version a project expects

Set `min-version` under `[general]` to the earliest release that supports the project’s config. An older fastgate exits 2 with FG2035. The setting has no upper limit.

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
| On Linux, a user systemd manager of systemd 254 or newer, such as Ubuntu 24.04 or newer (`systemd-run --user --scope` works) | fastgate runs every target in a systemd user scope with swap off, so a build cannot exhaust the machine | exit 3, FG6031. On a CI container with no user systemd, follow `09_wiring.md` § In CI |
| Git | selection reads the changed paths from Git | FG3001 outside a Git work tree, FG3004 when Git fails |
| The project's own tools (cargo, go, bun, uv, the linters) on `PATH` or named by `executable` | fastgate's built-in Rust runner uses the project's Cargo and libtest | the target or unit cannot start: FG6024 or FG9002 |

`fastgate doctor` inspects the machine's fastgate settings, and `fastgate status --machine` shows the `can use` lines for systemd scopes, write accounting and the memory-pressure stop.

## The home

fastgate keeps its state in one folder per machine, `~/.fastgate`, readable by its owner only. Its machine settings file cannot stand in for the project’s `fastgate.toml`. Run `fastgate home init` from a project to create the machine settings if needed. Without the installer, the first run creates the folder. `FASTGATE_HOME` moves it and must be an absolute path. Use one home on a local disk for all runs, because it holds the stored passes, the timings and the memory peaks that the queue plans with. The queue itself is one per account, so runs with two homes still share it. `fastgate help home-folder` lists what it holds, and `fastgate home status` shows its state.

## Uninstall

Start from a project folder with a fastgate.toml. Ask the user first, because it removes the program and all that fastgate kept for the account.

```sh
fastgate uninstall --dry-run     # what goes, with sizes; removes nothing
fastgate uninstall --yes         # after the user said yes
```

It removes the home, and `~/.fastgate` too when `FASTGATE_HOME` names another, then the machine queue, the scratch and RAM folders runs use, and last the program. `--keep-cache` keeps each home's `cache` folder, whose passes a later install there reuses. It refuses while a run holds or waits for a share of the machine (FG1025, exit 3). With no terminal it removes nothing without `--yes` (FG1024, exit 2). A project's own `fastgate.toml` and `.fastgate/` stay: delete them in each project that no longer uses fastgate. The list names what else stays, such as another fastgate on `PATH` or a test database container, with how to remove it. Windows cannot remove a running program, so there the list names it to delete afterwards.
