# fastgate-lang-web

Holds everything fastgate knows about Vitest, Jest and Bun, behind the run crate's `Language` hook, so the run crate never names them.

## Public API

| Item | What it gives |
|---|---|
| `Web` | the run's `Language` for the tests of a TypeScript or JavaScript project: its runner, and what a pass depends on beside the checkout. `Web::new` takes the folder for Jest's cache, made only when a Jest target asks for it, and whether the run reuses nothing. The CLI registers it |
| `Folder` | the type of that folder's maker |

## How a target runs

One start of the tool runs the whole target, with the run's thread grant as its worker count.

| Tool | Found in | Results from |
|---|---|---|
| Vitest 3 or newer, Jest 29 or newer | the nearest `node_modules` up to the top of the checkout, started with `node` | fastgate's reporter in `fastgate/reporters/`, which writes one line for each event |
| Bun | `PATH` | Bun's JUnit file, plus the retries and the errors between cases that only its printed output tells |

`executable` replaces the program and `launcher` goes before it. Nothing is ever installed: a missing tool is an error that names the project's install command.

A pass needs a whole report, a clean exit, one passed case and no error outside the cases. A missing snapshot fails and is not written. A case that skips itself is counted and proves nothing.

| Module | What it does |
|---|---|
| `install` | finds the tool, and what tells one install from another |
| `pass` | lists what a pass depends on beside the checkout's files |
| `runner` | starts the tool; `chosen` turns a filter into a file and a pattern, `node` and `bun` read the results, and `report` adds them up |
| `near` | in a run of every file over a change, ranks the test files so Vitest and Jest start those nearest the change first. A thread scans the imports of the checkout's JavaScript and TypeScript files while the tool starts, through `fastgate_workspace::near`, and writes a rank for each test file: 0 for a file with a case that failed on fastgate's last run, one more than its steps for a file the change reaches. `FASTGATE_NEAR` names the answer. Jest gets `--testSequencer` with `reporters/jest-sequencer.cjs`, which extends Jest's own default sequencer; Vitest's reporter puts a subclass of its `BaseSequencer` in `sequence.sequencer` from `onInit`, before Vitest builds the sequencer, and keeps each project and group together. Both order the files with `reporters/near.cjs`: the nearest file, then the one that took longest last time, then the next nearest, until no near file is left, because a long file that starts last holds up the whole run. While the tool knows no times, the near files all come first. A file Jest marks as failed stays first, the other files keep the tool's order, and nothing is added or dropped. An answer that is not there yet keeps the tool's order. A project that names its own Jest sequencer (in its arguments, a `--config` file, a `jest.config.*` or a `package.json` up to the top of the checkout), or a Vitest sequencer or shuffle of its own, keeps its order. Bun has no hook and keeps its order |

## What fastgate reuses

fastgate reuses a pass per target: the target's pass answers while nothing changed that the target can read. It keeps no result of a single test file. The table says what each runner adds to that.

| Runner | What fastgate reuses |
|---|---|
| Vitest, Jest and Bun | the target's pass |
| pytest | the target's pass |
| Rust | the target's pass. `gate` and `run --changed` run only the packages that an edit reaches |
| Go | the target's pass, and Go's saved result of each unchanged package. fastgate drops that result where the tests can read a file that Go does not see |
| CTest (C and C++) | the target's pass, and the build: only what changed is compiled |
| .NET | the target's pass, and the build: only what changed is compiled |
| a plain command | the target's pass |

Jest starts several test files in one process, one after another. A test that changes a Node module, or that fails after its file has ended, can then change the result of the next file. Which file comes next differs from run to run, with and without fastgate.

## Limits

- Snapshots behave as they do on CI. Vitest then also fails a file that holds an obsolete snapshot, which it only mentions on a developer's machine.
- Vitest keeps its transform cache in `node_modules`, where it always does.
- Bun has no flag against writing snapshots, so its tests run with `CI=true`, under which `test.only` is an error. With no snapshot file at all, the red run still leaves an empty one.
- A Bun without `--parallel` ignores the flag. Its files then run one after another, and the run says so.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract, the reporters' event reader and the JUnit reader.
- `fastgate-workspace`, for the typed run config (`Run`, `Suite` and `SuiteTool`), the import scan and the thread that ranks the test files against a change.
- `fastgate-diag`, for the diagnostics a run reports.
- `fastgate-base`, for paths, hex text and trace spans.
- serde and serde_json read `package.json`.
- sha2 names the packages of an install that has no file of its own.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-web`). The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/web.rs`, with a stand-in for each tool. The ignored ones in `web/real.rs` and `web/near.rs` start the real tools: `FG_WEB_VITEST` and `FG_WEB_JEST` each name a `node_modules` folder. `scripts/release/live-tests.sh runners::web` installs the pinned tools and runs them.

A project that selects its own test files can use a launcher ending in `{args}`, for example `launcher = ["bun", "run", "test:unit", "{args}"]`. The driver receives the paths, native reporter flags and test arguments directly. For Bun the driver owns file scheduling because parallel workers can load the default preload alongside a custom configuration. It must forward the flags and tool exit status. The driver owns selection, so the target always runs fresh and `cache.why` names the project driver. Leave `cache-inputs` out, or set it to `"never"`. `"declared"` and `executable` are refused.
