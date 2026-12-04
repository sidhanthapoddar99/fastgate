# fastgate (the program)

The `fastgate` command-line program: one Cargo workspace, one crate per job.

| Crate | Package | Job |
|---|---|---|
| `crates/cli` | `fastgate` | the binary: commands, help, JSON output, exit codes |
| `crates/diag` | `fastgate-diag` | diagnostic codes, tool findings and SARIF |
| `crates/workspace` | `fastgate-workspace` | config, project discovery, Git facts and selection |
| `crates/store` | `fastgate-store` | home layout, SQLite, timing history and TUI settings |
| `crates/exec` | `fastgate-exec` | process launch, supervision, capture and retirement |
| `crates/cache` | `fastgate-cache` | declared inputs and retained verdict records |
| `crates/queue` | `fastgate-queue` | shared resource admission and lease lifecycle |
| `crates/run` | `fastgate-run` | builds, test runs and verdicts |
| `crates/lint` | `fastgate-lint` | lint, format and typecheck invocation |
| `crates/db` | `fastgate-db` | test PostgreSQL sessions and borrower cleanup |
| `crates/status` | `fastgate-status` | the machine status document and readers |
| `crates/tui` | `fastgate-tui` | terminal status and run progress |

## Run it on the host

From this folder, with the toolchain that the repository's `rust-toolchain.toml` pins (Rust 1.100.1 with clippy and rustfmt):

```sh
cargo run -p fastgate -- --version
cargo build --release          # target/release/fastgate
```

## Test it

From the repository root, run `./ctl test fastgate` for the workspace's unit
tests, integration tests, and doctests. The same Cargo worker runs in the
gate. Use `./ctl gate lint` for rustfmt and Clippy, and `./ctl gate
typecheck` for `cargo check`.

## Stack additions

The root `AGENTS.md` lists the stack. These are the crates added beyond that list, each with its reason. Every one is declared once in `[workspace.dependencies]`.

sha1 0.11.0, for Git blob identities. Ordinary file keys also use SHA-256 to bind the working bytes. The binary uses clap for argument parsing. The built-in Rust runner drives Cargo and libtest directly. Crates added with the command line and the home, each declared once in `[workspace.dependencies]`: serde_json, for every `--json` document; strsim, for the closest name to a typo; rusqlite for the home's store, with SQLite bundled by the default build on every platform; sha2, for derived project IDs; tempfile, for atomic writes in the home's own folders; libc, for opening `VERSION`, and in `fastgate-run` a runner's report, without following a link or blocking on a pipe; jsonschema, a test-only dependency that checks each document against its schema. Crates added with the config: toml and jsonc-parser, because every error must name its line and column; globset, so includes and rules match paths the same way; schemars, so the committed schemas cannot drift from the types; regex, test-only, which checks the duration and name patterns against their checks. Crates added with the runners: quick-xml 0.42.0, which reads the JUnit report a runner writes; toml in `fastgate-run`, which reads the Cargo manifests that find the workspace root, for `check` and before each `run`; nix 0.32.0 with its `fs`, `process`, `resource` and `signal` features, which opens a target's folder and the files a child wrote in it without following a link, makes fastgate a child subreaper and reaps its targets, and reads the kernel's waited-child write charge; rustix 1.1.6 with its process API, which signals descendants through pidfds so a reused process ID cannot hit other work; signal-hook 0.3.18, which catches SIGINT, SIGTERM and SIGHUP on a thread, so a stopped run kills its processes and exits 130. The queue also uses rustix to open queue files and folders, wait on a process, and signal it through a pidfd. It uses signal-hook's flag API so the launcher can end the run's tree on cancellation. The runner also uses the existing sha2 dependency to isolate each RAM Cargo namespace by its workspace and original output path. Crates added with the lint units: toml and jsonc-parser in `fastgate-lint` too, to follow config inheritance during checks, and rustix 1.1.6 to apply Linux CPU grants through safe system-call bindings. The findings module in `fastgate-diag` takes serde_json for its documents and jsonschema to test SARIF against its schema. Clippy coverage uses the workspace’s existing `syn` parser to follow Rust module declarations and corroborates them with Cargo compiler dep-info. Modules behind unknown configuration, macros, block-local declarations, or unreadable and unparseable sources earn no coverage. Crates added with the live view: ratatui 0.30.2 without its default features, with `crossterm_0_29` and `layout-cache`, in `fastgate-tui` only, because it draws tables, bars and sparklines on any terminal and its test backend lets the screens be compared as text; toml_edit 0.25.21 in `fastgate-store`, because saving the theme must keep every comment and key a person wrote in `tui.toml`; the run view adds no crate, because it draws with ratatui's styled lines and crossterm's cursor and clear commands; rustix's `termios` feature, which tells whether bare `fastgate` is the terminal's foreground job, and its `pty` feature for the CLI's tests only, which give that check a real terminal. `fastgate-exec` takes toml for one test only, which reads every crate's manifest and checks that its tests turn the scratch guard on. It also takes nix's `ptrace` feature for one test only, which traces the startup shell and holds each child's exit to prove the shell waits for every child it forks before it execs the workload.

On Linux, `fastgate-exec` uses systemd command-line tools for bounded unit operations. The native case supervisors use libproc for process-group membership on macOS and firehazard for Job Object operations on Windows.
