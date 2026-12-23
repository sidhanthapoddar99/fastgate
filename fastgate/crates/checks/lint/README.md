# fastgate-lint

Runs a project's own lint, format and typecheck tools at their pinned versions over the files each tool would check, and reads their reports into one finding format, so a unit passes only on positive evidence that its tool checked all of it.

## Public API

| Module | What it gives |
|---|---|
| crate root | `Job` and `run_jobs` (from `engine`): run units side by side, each told its share of the threads, one result per job in input order. `Ctx`, `Control`, `Scope` and `ReportBudget` (from `run`) |
| `run` | `Ctx`, what every unit of one run shares; `Control`, the enclosing lease's containment and live machine check; `Scope`, a full unit or the Git paths eligible for a partial check; `Watch` and `CommandBaseline`, what a check saw of its inputs before its tool started; `ReportBudget`, one allowance for every report of an invocation; `checked_args` and `PublicationInputs`; `CheckoutDir`, the one folder that holds what tools write for a checkout, `keyed` and `BuildDirFault`; `folders`, which lists and cleans those folders; `basis`, what a stored pass of a unit rests on, for each tool whose `pass_reads` says what it reads, and `None` for any other tool |
| `run::invoke` | `call`, `call_as`, `Checked`, `check_words`, `unreadable`, `error`: start a pinned tool and report a structured failure without echoing its output. Each unit checks its tool's version first; a later unit of the same command whose launch is the same, files included, takes that answer instead of starting the tool again |
| `run::by_file` | `run`, `chunks`: the formatter in chunks that fit one command line |
| `inputs` | `Paths`, `paths`, `working_dir`, `listed`: a unit's paths turned into the words its tool takes, each checked against the project's file list. `configs` finds the config files to watch, `snapshot::Snapshot` records them before and after a check, `receipt` binds each path a tool lists to the identity of its file and of every link on the way, keeps the versions a command's tools gave while its scan window runs, and keeps the window's answer from its first check, which the CLI makes once every tool has ended and before it keeps a pass. The window leaves out what `LeftOut` names, the `[cache] exclude` names where Git tracks nothing, and a closed folder in Cargo's ignored `target/tmp` of a Rust unit that no tool names. `verified::open` opens an evidence file without following a link |
| `tool` | `Argv`, a tool's command line, with the no-fix and thread words last so a check never edits a file; `Exit` and `meaning`, what each exit code means; `version_in`, the exact version line |
| `parse` | `Report`, `Warnings`, `json_error`: a tool's report read whole and checked against its exit code. Anything else leaves the unit not run |
| `language` | the `Language` and `Toolchain` traits, `Check`, `register` and `of`: the hook through which a language crate adds its own tools. The CLI registers each language once at start |
| `tools` | the tools lint runs itself: tsc, oxlint and oxfmt in the public `tools::js`, and Ruff, mypy and ty in a crate-private `python` module. Each gives its command lines, exit codes, version records, configs and report readers. The engine asks this module about a tool and names none itself |
| `pool` | `each`, `workers`: work spread over threads, at most a given number at a time, results in order |

## Depends on

- `fastgate-diag`, for `Finding`, `UnitResult`, `Evidence` and the `lint` codes: every verdict and fault is in its shapes.
- `fastgate-base`, for the safe file open, file identity, path inspection and the credential-name rule, so no input is read through a link or from a credential file, and the path glob dialect for TypeScript project patterns.
- `fastgate-workspace`, for the `check` config: `Unit`, `Tool`, `Discovery` and the unit's paths.
- `fastgate-store`, for the project ID and the home's lint cache, where a tool that writes artifacts gets a build folder outside the source tree.
- `fastgate-exec`, for bounded output capture, owned child processes and the I/O pool. Its tests take the `test-scratch` feature, so a test build uses the fixture runtime.

## Tests

Unit tests sit beside the code, such as `src/tools/report_tests.rs`, `src/tools/table_tests.rs` and `src/inputs/recent/tests.rs`. The report readers' tests read recorded tool output from `tests/fixtures/`. The integration tests are one harness, `tests/main.rs`, Unix only: each builds a scratch project and runs a stand-in tool from `tests/fakes/`.

Run them with `fastgate run checks` from the repo root, or `fastgate run checks --filter <part of a name>` for some, or by hand from `fastgate` with `cargo test -p fastgate-lint` under the repository's memory guard, which `AGENTS.md` names.
