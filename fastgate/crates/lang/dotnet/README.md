# fastgate-lang-dotnet

Holds everything fastgate knows about `dotnet test`, behind the run crate's `Language` hook, so the run crate never names it.

## Public API

| Item | What it gives |
|---|---|
| `Dotnet` | the run's `Language` for the tests of a .NET solution: its runner, and what a pass depends on beside the checkout. The CLI registers it |

## How a target runs

One start of `dotnet test` builds and tests the whole solution or project. The run's width is the number of modules at once, and the number of processors each module sees.

| Platform | Chosen by | Results from |
|---|---|---|
| VSTest | the default | the TRX file that each module writes |
| Microsoft.Testing.Platform | `test.runner` in the nearest `global.json`, from SDK 10 | the same, when every test module knows the flag: what each project was restored to says so. Else the exit code of the whole run, as one case, with a warning |

On Microsoft.Testing.Platform two modules that start together can pick the same file name, so `reporters/dotnet.targets` gives each project a report folder of its own. The environment names that file in `AfterMicrosoftNETSdkTargets`, before any files the target's own environment names there; in strict mode that is never fastgate's own variable. A pass holds the content of each file named there, and the absence of one that is not there yet, and checks those files for a floating version as it checks the project's own. A name the build resolves itself keeps no pass: a relative one, a wildcard, a property `$(…)`, an item list `@(…)` or an escape such as `%3B`. A project that sets that property itself without keeping its value loses the folder, and the missing report is a fault. VSTest creates each report file under a name that did not exist, so it needs no help.

The compiler server listens on a pipe of this run alone and is stopped at the end. No other build server is started, and those of the user are never used or stopped.

A pass needs a whole report of every module, a clean exit and at least one test. A report that holds fewer tests than it counts, or than the summary counts, is a fault. Any outcome but `Passed` and `NotExecuted` is a failure.

| Module | What it does |
|---|---|
| `project` | finds the solution or project, and the platform |
| `sdk` | finds the SDK's folder |
| `pass` | lists what a pass depends on beside the checkout's files, without starting a program |
| `runner` | starts `dotnet`; `start` holds its calls, `modules` picks the report's flag, `errors` reads the build's errors, and `report` adds everything up |

## Limits

- On VSTest, `dotnet test` on a solution builds only the test projects and what they use. A project that no test uses can be broken while the target passes.
- The build decides by file times what to compile, as it always does. A source file that gets an older time than its output is not compiled again.
- Two runs in one checkout write the same `bin` and `obj`.
- The first use of .NET on a machine writes the user's NuGet settings, so that run's pass is not kept.
- A `dotnet` that only starts another program, such as a version manager's stand-in, gives no SDK folder. Its target runs without a compiler server and never reuses a pass.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract and the TRX reader.
- `fastgate-workspace`, for the typed run config: `Run`, `Suite` and `SuiteTool`.
- `fastgate-diag`, for the diagnostics a run reports.
- `fastgate-base`, for the program lookup, paths and trace spans.
- jsonc-parser reads `global.json`, which may hold comments, and serde_json what a restore wrote.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-dotnet`). The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/dotnet.rs`, with a stand-in for `dotnet`. The ignored ones in `dotnet/real.rs` need a real SDK on `PATH` and fetch packages from NuGet. `scripts/release/live-tests.sh runners::dotnet` installs the pinned SDK and runs them.
