# Install fastgate and pin its version

fastgate is one binary, `fastgate`, for Linux. It has no published release yet. When `fastgate --version` fails, ask the user where their copy comes from before you build one, because a program installed for the account is theirs to choose.

## Build it from a checkout

The fastgate repository holds the program's Cargo workspace in `apps/fastgate/`. Its `rust-toolchain.toml` pins the Rust version, and rustup installs that version on first use.

```sh
cd <fastgate checkout>/apps/fastgate
cargo build --release --locked     # writes target/release/fastgate
```

Put `target/release/fastgate` on `PATH`, or call it by its full path. Then run `fastgate --version`.

## Pin the version a project expects

fastgate keeps no version key in `fastgate.toml`. Pin it where the project pins its other tools, and make the project's gate script refuse any other version, because a newer fastgate can select or judge differently:

```sh
want=<the version the project accepts>
have=$(fastgate --version --json | jq -r .version)
[ "$have" = "$want" ] || { echo "fastgate $want is required, found $have" >&2; exit 3; }
```

`fastgate --version --json` prints a document with `program` and `version`. Exit 3 is the right refusal, because the gate could not run its checks.

## What the machine needs

| Need | Why | Without it |
|---|---|---|
| Linux with a user systemd manager (`systemd-run --user --scope` works) | fastgate runs every target in a systemd user scope with swap off, so a build cannot exhaust the machine | exit 3, FG6031. On a CI container with no user systemd, set `FASTGATE_GUARD=off`; children then run with no guard and the output says so |
| Git | selection reads the changed paths from Git | FG3001 outside a Git work tree, FG3004 when Git fails |
| strace | observed inputs, used by `fastgate audit` and by traced result reuse | those features say they are off; `fastgate status --machine` lists what fastgate can use |
| The project's own tools (cargo, go, bun, uv, the linters) on `PATH` or named by `executable` | fastgate runs the project's own toolchain and linters; only its Rust test engine, nextest, is bundled | the target or unit cannot start: FG6024 or FG9002 |

`fastgate doctor` inspects the machine's fastgate settings, and `fastgate status --machine` shows the `can use` lines for systemd scopes, write accounting, the memory-pressure stop and strace.

## The home

fastgate keeps its state in one folder per machine, `~/.fastgate`, created on first use and readable by its owner only. `FASTGATE_HOME` moves it and must be an absolute path. Every fastgate run on the machine must use the same home on a local disk, because one home is one queue: it holds the peaks and output the queue plans with. `fastgate help home-folder` lists what it holds, and `fastgate home status` shows its state.
