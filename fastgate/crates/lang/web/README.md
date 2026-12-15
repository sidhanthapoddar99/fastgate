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
| `runner` | starts the tool; `chosen` turns a filter into a file and a pattern, `node` and `bun` read the results, `opened` starts the recorder, and `report` adds them up |

## Test files that keep their result

With `[cache] reuse = "opened"`, after an edit, Vitest and Jest run only the test files that the edit can reach. It is a trial: a few known cases can still keep a wrong pass, and they are being fixed. Without that setting fastgate loads no recorder and every test file runs. fastgate knows them from a record of what each test file really opened, not from a scan of its imports.

1. **Record.** A green run writes down, for each test file, every file that it read, looked for or imported, and every folder that it listed. What the tool itself and its setup files open counts for each test file.
2. **Compare.** Before the next run, a test file keeps its result when nothing in its record changed, and when no new file could change a lookup or a list in it.
3. **Run the rest.** The tool gets the list of the test files to leave out, and the report counts them as reused, in the text and as `kept_files` in `--json`.

Every test file runs when one of these changed: a config file of the tools, `package.json`, a lock file, an installed package, the environment, the tool's version, a link, or the target's settings. A test file that failed stores nothing, so it runs until it passes. In about one run in a hundred, fastgate runs one kept test file all the same. If that file fails, fastgate says so and deletes every stored pass of the target.

Any other `reuse` value leaves this off, and `--no-cache` ignores it. A test that a recorder could break is worse than a slow one, so a recorder that fails never fails a test: the run keeps nothing and says why.

### Which runners have it

| Runner | Records opened files | Why, or why not | What fastgate reuses |
|---|---|---|---|
| Vitest | with `reuse = "opened"`, a trial: 4.1.12, 5.0.3 and 5.1.2 | Each test file has a process or a thread of its own. Node can load the recorder before anything else, the same way on Linux, Windows and macOS | the target's pass, and each test file that an edit does not reach |
| Jest | with `reuse = "opened"`, a trial: 29.7.0 and 30.5.2 | Each test file has a module registry of its own, and Jest opens its files through functions that the recorder can watch | the same |
| Bun | no | Bun has other hooks than Node. Nobody has shown that they see every file a test opens | the target's pass |
| pytest | no | The test files of one process share it. A file can use what an earlier one loaded, and no hook tells. A process for each file closes the cases we know, but costs too much: pydantic's tests took 80 s of CPU instead of 50 s, and 107 s with recording, measured on a busy workstation | the target's pass |
| Rust | with `reuse = "opened"`, a trial, on Linux | Each case has a process of its own, and the kernel tells which files it opens | the target's pass, and each case that opened nothing that changed. `gate` and `run --changed` run only the packages that an edit reaches |
| Go | no | Go does it itself: it knows the files and the variables that a package's tests read, and answers from its own saved result | the target's pass, and Go's saved result of each unchanged package. fastgate drops that result where the tests can read a file that Go does not see |
| CTest (C and C++) | no | A test is any program. There is no way to watch what one opens that works the same on Linux, Windows and macOS | the target's pass, and the build: only what changed is compiled |
| .NET | no | One start of `dotnet test` runs every module, and .NET has no hook that tells which test opened a file on each system | the target's pass, and the build: only what changed is compiled |
| a plain command | no | fastgate knows nothing of the tests inside it | the target's pass |

The target's pass answers while nothing changed that the target can read. Every runner has that.

### What runs every time

The report counts these test files as `always`:

- one that starts another program or a worker thread, or loads a native addon;
- one that uses `node:sqlite`, `node:wasi` or Vite's `import.meta.glob`;
- one that opens a file that Git ignores and that no key holds, or that reads what another test file wrote;
- one whose test environment is a file of the project, under Vitest.

A whole target keeps no test file, and the report says why, when:

- the tool has another version than the ones above, because the recorder reads the tool's inner parts. `executable` on the target counts as another version;
- its test files share a process: `isolate: false` or a `vm` pool in Vitest;
- it collects coverage, runs in a browser or checks types, because the tool then needs every test file;
- the tool's own process starts a program, for example in a global setup.

Two setups gain little or nothing:

- **ts-jest with full type checks.** It reads the whole TypeScript program for each file that it compiles, so any source edit runs every test file. Its `isolatedModules` setting compiles each file alone, and then only the files that an edit reaches run.
- **Vitest, when a new file has a name that an import asks for** with a path the code puts together. Vite does not say who asked, so every test file runs once.

One thing no record shows: Jest starts several test files in one process, one after another. A test that changes a Node module, or that fails after its file has ended, can then change the result of the next file. Which file comes next differs from run to run, with and without fastgate.

### To add a runner or a version

- A version: run the ignored tests of `crates/interface/cli/tests/runners/web/breaks.rs` with it, then add it to the list in `runner/opened.rs`.
- A runner: it needs a hook that sees every file a test opens or looks for, on Linux, Windows and macOS, and a way to tell which test file asked. Test files that share a process need a proof that none uses what another one loaded.
- A runner that can do both fills `records` and `configures` of the run crate's `Language` hook. The stored record, in `fastgate-cache`, is the same for every runner.

### How the path rules were checked

Records hold paths from the top of the checkout, with the letters that the disk holds and behind every link. The tests run the recorder's path code with the rules of Linux, macOS and Windows. They run on Linux, so a record has not been made on macOS or Windows yet.

## Limits

- Snapshots behave as they do on CI. Vitest then also fails a file that holds an obsolete snapshot, which it only mentions on a developer's machine.
- Vitest keeps its transform cache in `node_modules`, where it always does.
- Bun has no flag against writing snapshots, so its tests run with `CI=true`, under which `test.only` is an error. With no snapshot file at all, the red run still leaves an empty one.
- A Bun without `--parallel` ignores the flag. Its files then run one after another, and the run says so.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract, the reporters' event reader and the JUnit reader.
- `fastgate-workspace`, for the typed run config: `Run`, `Suite` and `SuiteTool`.
- `fastgate-diag`, for the diagnostics a run reports.
- `fastgate-base`, for paths, hex text and trace spans.
- serde and serde_json read `package.json`.
- sha2 names the packages of an install that has no file of its own.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-web`). The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/web.rs`, with a stand-in for each tool. The ignored ones in `web/real.rs` and `web/breaks.rs` start the real tools: `FG_WEB_VITEST` and `FG_WEB_JEST` each name a `node_modules` folder.
