# fastgate

The `fastgate` binary: it parses a command line, calls the crates that do the work, and prints the result as text or one JSON document with a stable exit code.

## Public API

It is a binary, so it has no library API. Its interface is the command line: the commands, their flags, their `--json` documents (schemas in `fastgate/schemas/commands/`) and the exit codes. The main modules:

| Module | What it holds |
|---|---|
| `commands` | One module per command, each exporting `SPEC`. `ALL` registers them and sets their order in `fastgate --help`: `plan`, `run`, `gate`, `times`, `status`, `last`, `tui`, `why`, `help`, `explain`, `schema`, `check`, `drift`, `inspect`, `lint`, `typecheck`, `init`, `config`, `doctor`, `home`, `cache`, `queue`. A command never prints; it returns an `Outcome` or a `Failure`, and lints in the module enforce that |
| `frame` | What every command runs in: the parser built from each `Spec`, printing (`emit`, `render`), the exit codes (`exits`), the command catalog behind `--help` and `help --json`, the agent guide (`skill`), the run's events and live view (`events`), queue admission evidence, the worker replay of an admitted plan (`worker`), suggestions for a mistyped name, and the panic and crash handlers |
| `selection` | What `plan` and `check` share: the config loaded and compiled, the tree check, and a plan as text and as JSON |
| `runview` | What `run` and `times` share: which targets a run takes and which it leaves out, the slow-first order from history, the timings a run records, its failures, verdict and output |
| `warnings` | The open warnings of a project: what a run or a gate adds to its document (`after`), the block that every command prints (`text`), and where `fastgate improve set` keeps what is ignored (`set`) |
| `languages` | Registers the Rust and Go crates with the run and lint hooks, the one place the binary names a language |
| `version` | The product version from `fastgate/VERSION`: embedded in a release build, read at runtime in dev and test builds |

`build.rs` sets the `fastgate_embedded_version` cfg for release builds. The `bundled-sqlite` feature, on by default, builds SQLite into the binary through `fastgate-analytics`. The `schema` feature, also on by default, builds the JSON Schemas behind `config schema` and `config explain` through `fastgate-workspace`; a build without it answers both with an error.

## Depends on

The CLI may depend on any workspace crate. It takes these:

- `fastgate-diag`, for the diagnostics, codes and findings every command returns and the frame renders.
- `fastgate-base`, for the run ID, the `FASTGATE_*` variable names, safe file reads and writes, the byte and duration formatters, the secret-name rule, the clock and child launch.
- `fastgate-workspace`, for the config, selection, Git facts and the tree check.
- `fastgate-store`, for where the home is, its run logs, project IDs and the checkout lock.
- `fastgate-analyze`, for what the kept runs say in `fastgate analyze`.
- `fastgate-analytics`, for the timings that `times`, `home`, the end of a run and a gate, and the run's slow-first order read and write, and for the warnings and suggestions that `improve`, every run and a person's terminal show.
- `fastgate-exec`, for supervised children, scratch, native case dispatch and the supervisor on macOS and Windows.
- `fastgate-link`, for the link between a coordinator and its workers: the sealed report, the live events and the parent proof. Its `test-link` feature, on only for the tests, lets `FG_TEST_LINK=portable` run the portable link on Linux.
- `fastgate-schedule`, for queue requests, limits, caps and the wait reasons the commands print.
- `fastgate-queue`, for leases, the launcher, the machine seam and the `queue` commands.
- `fastgate-run`, for the run session, case results and verdicts.
- `fastgate-cache`, for cache maintenance, pass records and the inventory of what a check reads.
- `fastgate-lint`, for the `lint` and `typecheck` engine.
- `fastgate-lang-rust` and `fastgate-lang-go`, registered in `languages` so the run and lint reach each language through its hooks.
- `fastgate-slop`, for `drift` and the project rules that `inspect` and `gate` check.
- `fastgate-status`, for the status document behind `status` and the live view.
- `fastgate-tui`, for the live view, the run's terminal lines and `tui.toml`.

Outside the workspace: `clap` parses the command line; `serde` and `serde_json` write the JSON documents; `toml` writes the config `init` makes; `sha2` digests a worker's plan and a config for history; `strsim` finds the nearest name for a mistyped command; `tempfile` holds captured output on macOS and Windows; `rustix` (Unix) gives process groups, memfd reports and `openat2`.

## Tests

`inspect` reports the places checked and violations for each rule in
`.fastgate/rules/*.yaml` in text and JSON. A rule matching nothing fails
even at `hint` level. The gate shows a summary when the project has rules.
`inspect --rules PATH` explains the applicable rules and exceptions without
running them. The command tests cover both modes and their JSON output.

Unit tests sit beside the code in `src/`. The integration tests are one linked harness, `tests/main.rs`, with groups in `tests/analysis/`, `tests/commands/`, `tests/execution/`, `tests/queue/` and `tests/runners/`, and shared fixtures in `tests/common/`. They run the built binary in a sample Git project with its own `HOME`, `FASTGATE_HOME`, queue runtime and scratch. They run on Linux only; other systems run a few that check what differs there. The Go runner tests need Go from `.mise.toml`.

Run them with `fastgate run cli` from the repo root, or `fastgate run cli --filter <part of a name>` for some. By hand, from `fastgate`: `mise exec -- cargo test -p fastgate`, under the repository's memory guard, which `AGENTS.md` names.
