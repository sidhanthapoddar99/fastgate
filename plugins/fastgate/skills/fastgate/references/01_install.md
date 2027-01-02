# Install fastgate and pin its version

fastgate is one program, `fastgate`, for Linux, macOS and Windows on x86_64 and arm64.

## Install or update it

Use the first command for the latest available release. For a pinned install, set `FASTGATE_VERSION` to the release the project requires before using the second command.

```sh
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --yes
curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh | sh -s -- --version "$FASTGATE_VERSION" --to ~/bin --yes
```

On Windows without Git Bash (PowerShell 5.1 or 7):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.ps1))) -Yes
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.ps1))) -Version $env:FASTGATE_VERSION -To "$HOME\bin" -Yes
```

Both scripts check the file against the release's `SHA256SUMS`, start it once and only then put it in `~/.local/bin` (`%USERPROFILE%\.local\bin` on Windows), or in the folder after `--to` / `-To`. A failed install leaves the old program as it was. A release can leave out a system whose build failed, as its notes say; then the script names that release in one line and installs the newest one with a file for the system, while `--version` / `-Version` with such a release fails. On Linux it needs glibc 2.28 or newer, so there is no file for a Linux with musl, such as Alpine.

On a terminal without `--yes`, the script offers `fastgate setup`. Setup is a set of pages, one per machine-wide choice: the cores tests may use, whether a run that is alone may use the rest too, the priority of builds and tests, the RAM cache limit, the space for stored passes (which can be turned off), the cleanup of old Rust builds by days and copies kept, and the theme. Each page shows the recommended option, fastgate's default, already picked, and has a row for an amount set by hand. Its last page opens the live view. With `--yes`, or with no terminal, the script asks nothing and changes nothing. An agent that installs fastgate for the user passes `--yes` and leaves the choices to the user, because they are the account's to make. The user can run `fastgate setup` at any time. `fastgate setup --json` lists the choices and what is set.

## Update an installed fastgate

Update only when the user asks, because the program is shared by every project and agent on the account.

```sh
fastgate update --check     # says whether a newer release is out; changes nothing
fastgate update             # installs the newest release in the place of this one
fastgate update <version>   # installs that release, also an older one
```

`fastgate update` makes the same checks as the install script on Linux, macOS and Windows, and a failed update leaves the program as it was. On Windows, the running program is put aside first and cleared on the next start of fastgate. If fastgate was installed by mise, `fastgate update` refuses to replace it (FG1031, exit 3) and names `mise upgrade` instead; `--check` still checks and names `mise upgrade`. When the installed version is the newest, or newer, it exits 0 and changes nothing. It refuses while a run holds or waits for a share of the machine (exit 3). `FASTGATE_RELEASES` names a folder or an address laid out as GitHub's releases, such as a mirror. The update writes only over a file that answers `--version` as a fastgate, and compares the release with the version that file names. When another update replaced the program while this one ran, it says `fastgate at <path> is already <version>; restart it.` when that one is the newest, and refuses with `fastgate at <path> was replaced since this one started; restart it` when the file there is not a fastgate; `update.replaced` is then `true` with `--json`, and `update.have` names the version there.

fastgate looks for a newer release by itself at most once a day, only beside a run that a person started on a terminal and in the live view. A live view notices another version put in its program's place, by its own Install or by `fastgate update` in another shell, and says so under the page's title. It then restarts into it by itself, once the user has pressed no key and moved no mouse for 10 seconds, no box or text field is open, and no export, install or save is under way. `R` restarts it at once, except while such an export, install or save still runs: the view then says which. The new program takes the place of the view with the same arguments, folder and terminal, and opens on the same page, row and run, so a view kept open in a tmux or herdr pane gets the new version without a new pane. On Windows it says to quit and open the view again. An agent's run never looks and never prints the line. `check-updates: false` in `~/.fastgate/fastgate.yaml` turns it off. A project's file cannot set it.

## When a run uses an older fastgate than the installed one

```text
this run uses fastgate 0.10.9, but 0.10.13 is installed: /home/robin/.local/bin/fastgate
```

Every `fastgate run` of an older version than the newest one on the computer prints this line at its end, and `newer_fastgate` in `--json` says the same. It is only a warning: the exit code stays as it is. Take it seriously, because faults that the newer version repaired come back in such a run.

- **Your shell is older than the update.** `command -v fastgate` shows which file it starts. Open a new shell, or start the file that the line names.
- **The project brings a version of its own,** for example with mise. Tell the user both versions, and change the pin only when they want it. fastgate does not know where a version is pinned.

Installed is the newest release that has run with this home, `~/.fastgate`, as long as its file is still there and unchanged. So a new version is named after its own first run, and one that was removed or replaced by an older one is named no more. A development build is never recorded. `fastgate queue` and the live view name the version of each run that is older than their own: `with the older fastgate 0.10.9`.

## Build it from a checkout

The fastgate repository holds the program's Cargo workspace in `fastgate/`. Its `rust-toolchain.toml` pins the Rust version, and rustup installs that version on first use.

```sh
cd <fastgate checkout>/fastgate
cargo build --release --locked     # writes target/release/fastgate
```

Put `target/release/fastgate` on `PATH`, or call it by its full path. Then run `fastgate --version`.

## Pin the version a project expects

Projects that manage tools with mise can pin a release in `mise.toml` via its `github:` backend (mise removed the `ubi:` backend):

```toml
[tools]
"github:sidhanthapoddar99/fastgate" = "0.9.2"
```

Update a mise-managed copy with `mise upgrade`; `fastgate update` refuses to replace it.

`min-version` in `.fastgate/fastgate.yaml` names the oldest release that may read the config. An older fastgate exits 2 with FG2035 and names the version to install. Raise it when the config uses a key of a newer release, and to at least 0.12.0 when CI or a script counts on `fastgate run` checking everything, because it took the tests alone before. There is no upper limit.

To hold one exact version, let the project's check script check it, because a newer fastgate can select or judge differently:

```sh
want=<the version the project accepts>
have=$(fastgate --version --json | jq -r .version)
[ "$have" = "$want" ] || { echo "fastgate $want is required, found $have" >&2; exit 3; }
```

`fastgate --version --json` prints a document with `program` and `version`. Exit 3 is the right refusal, because the script could not run its checks.

## What the machine needs

| Need | Why | Without it |
|---|---|---|
| On Linux, a user systemd manager of systemd 254 or newer, such as Ubuntu 24.04 or newer, and `busctl` on `PATH` (`busctl --user status org.freedesktop.systemd1` works) | fastgate runs every check in a systemd user scope with swap off, so a build cannot exhaust the machine | FG6031 stops the run (exit 3) when the guard is required. In a CI container without user systemd, `FASTGATE_GUARD=off` gives a warning instead if fastgate can verify that the children cannot swap. See `09_wiring.md` § In CI |
| Git | selection reads the changed paths from Git | FG3001 outside a Git work tree, FG3004 when Git fails |
| The project's own tools (cargo, go, bun, uv, the linters) in `node_modules/.bin`, `.venv/bin` or on `PATH` | fastgate's built-in Rust runner uses the project's Cargo and libtest | the check cannot start: FG6024 or FG9002 |

`fastgate doctor` inspects the machine's fastgate settings, and `fastgate status --machine` shows the `can use` lines for systemd scopes, write accounting and the memory-pressure stop.

## The home

fastgate keeps its state in one folder per machine, `~/.fastgate`, readable by its owner only. Its settings, `fastgate.yaml` and `languages/`, are the computer's own (`02_config.md` § The computer's settings). Run `fastgate home init` to create them if needed. Without the installer, the first run creates the folder. `FASTGATE_HOME` moves it and must be an absolute path. Use one home on a local disk for all runs, because it holds the stored passes, the timings and the memory peaks that the queue plans with. The queue itself is one per account, so runs with two homes still share it. `fastgate help home-folder` lists what it holds, and `fastgate home status` shows its state.

## Uninstall

Ask the user first, because it removes the program and all that fastgate kept for the account.

```sh
fastgate uninstall --dry-run     # what goes, with sizes; removes nothing
fastgate uninstall --yes         # after the user said yes
```

It removes the home, and `~/.fastgate` too when `FASTGATE_HOME` names another, then the machine queue, the scratch and RAM folders runs use, and last the program. `--keep-cache` keeps each home's `cache` folder, whose passes a later install there reuses. It refuses while a run holds or waits for a share of the machine, or while a prepared service of any project is still up (FG1025, exit 3). `fastgate resources gc` releases those services, and names each one that needs the command from another fastgate home. With no terminal it removes nothing without `--yes` (FG1024, exit 2). A project's own `.fastgate/` stays: delete it in each project that no longer uses fastgate. The list names what else stays, such as another fastgate on `PATH` or a test database container that an older fastgate left, with how to remove it. Windows cannot remove a running program, so there the list names it to delete afterwards.
