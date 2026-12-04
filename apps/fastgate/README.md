# fastgate (the program)

The `fastgate` command-line program: one Cargo workspace, one crate per job.

| Crate | Package | Job |
|---|---|---|
| `crates/cli` | `fastgate` | the binary: commands, help, JSON output, exit codes |
| `crates/diag` | `fastgate-diag` | one error type: stable code, cause, location, next command, exit class |
| `crates/config` | `fastgate-config` | project and global config into the typed model, with precedence and sources |
| `crates/git` | `fastgate-git` | changed paths, merge bases, blob IDs |
| `crates/select` | `fastgate-select` | pure: the rule model, the path matcher, selection with reasons |
| `crates/home` | `fastgate-home` | the `~/.fastgate` layout, its `VERSION`, atomic writes, the SQLite store |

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

sha1 0.11.0, for Git blob identities. Ordinary file keys also use SHA-256 to bind the working bytes. clap, because the binary needs an argument parser from its first line; cargo-nextest, the external Rust runner fastgate drives when selected or needed for fallback. Crates added with the command line and the home, each declared once in `[workspace.dependencies]`: serde_json, for every `--json` document; strsim, for the closest name to a typo; rusqlite with bundled SQLite, for the home's store, so no system library version matters; sha2, for derived project IDs; tempfile, for atomic writes in the home's own folders; libc, for opening `VERSION`, and in `fastgate-run` a runner's report, without following a link or blocking on a pipe; jsonschema, a test-only dependency that checks each document against its schema. Crates added with the config: toml and jsonc-parser, because every error must name its line and column; globset, so includes and rules match paths the same way; schemars, so the committed schemas cannot drift from the types; regex, test-only, which checks the duration and name patterns against their checks. Crates added with the runners: quick-xml 0.42.0, which reads the JUnit report a runner writes; toml in `fastgate-run`, which reads a project's `.config/nextest.toml` and the Cargo manifests that find its workspace root, for `check` and before each `run`; nix 0.32.0 with its `fs`, `process`, `resource` and `signal` features, which opens a target's folder and the files a child wrote in it without following a link, makes fastgate a child subreaper and reaps its targets, and reads the kernel's waited-child write charge; rustix 1.1.6 with its process API, which signals descendants through pidfds so a reused process ID cannot hit other work; signal-hook 0.4.6, which catches SIGINT, SIGTERM and SIGHUP on a thread, so a stopped run kills its processes and exits 130. The queue also uses rustix to open queue files and folders, wait on a process, and signal it through a pidfd. It uses signal-hook's flag API so the launcher can end the run's tree on cancellation. The runner also uses the existing sha2 dependency to isolate each RAM Cargo namespace by its workspace and original output path. Crates added with the lint units: toml and jsonc-parser in `fastgate-lint` too, to follow config inheritance during checks, and rustix 1.1.6 to apply Linux CPU grants through safe system-call bindings. The findings crate takes serde_json for its documents and jsonschema to test SARIF against its schema. Crates added with the test-code rules: tree-sitter 0.27.2 with tree-sitter-rust 0.24.2, tree-sitter-python 0.25.0, tree-sitter-typescript 0.23.2 and tree-sitter-javascript 0.25.0, because the rules read test code in every language through one parser library and its maintained grammars. `fastgate-lint` takes tree-sitter and its Rust grammar so Clippy credits only modules. Crates added with the live view: ratatui 0.30.2 without its default features, with `crossterm_0_29` and `layout-cache`, in `fastgate-tui` only, because it draws tables, bars and sparklines on any terminal and its test backend lets the screens be compared as text; toml_edit 0.25.21 in `fastgate-home`, because saving the theme must keep every comment and key a person wrote in `tui.toml`; the run view adds no crate, because it draws with ratatui's styled lines and crossterm's cursor and clear commands; rustix's `termios` feature, which tells whether bare `fastgate` is the terminal's foreground job, and its `pty` feature for the CLI's tests only, which give that check a real terminal. The process crate takes toml for one test only, which reads every crate's manifest and checks that its tests turn the scratch guard on. It also takes nix's `ptrace` feature for one test only, which traces the startup shell and holds each child's exit to prove the shell waits for every child it forks before it execs the workload.

The question-tree crates add no crate. `fastgate-tree` and `fastgate-segment` take sha2, for the digests that name nodes, answers and keys and for the store files' checks. `fastgate-answer` takes rustix for `statx` and the per-component path walk through safe system-call bindings, and sha2 for content digests. `fastgate-passes` takes rustix to open the store's files and folders without following a link, tempfile to write each new file under a temporary name before it is renamed into place, and sha2 to name each published file by the digest of its bytes and each checkout's seal by the digest of its root's path and identity. The tests of `fastgate-answer`, `fastgate-segment`, `fastgate-walk` and `fastgate-reuse` take tempfile for their fixture folders, and `fastgate-walk`'s tests take `fastgate-process` with `test-scratch`, because they trace real children and must keep scratch in the fixture runtime.

The process crate uses zbus 6.2.0 for bounded, read-only queries over a reused user bus connection. Tokio 1.54.1 drives the connection and its deadlines. The broker owner must match the local systemd manager before a query can supply ownership evidence. Unsupported queries still use the existing bounded systemctl client.
