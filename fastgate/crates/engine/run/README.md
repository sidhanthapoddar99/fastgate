# fastgate-run

Runs a list of targets and judges them: the runner contract a language crate fills, the process tree each target runs in, the reconciling of results with the cases selected, and the budget each case is judged on.

`session::run` runs the targets. Each target goes through `driver::drive`, which takes any `contract::Runner` and gathers its evidence. `verdict::decide`, the one place a verdict is decided, turns that evidence into one status per case and per target. This crate names no language: the CLI registers each language crate's hooks.

## Public API

| Module | What it gives |
|---|---|
| `contract` | `Runner`, `RunCtx`, `Capabilities`, `Grain`, `Schedule`, `CasePriority`, `Listing`, `Filter`, `ResultSink`, `Report`, `RunEnd`, `Executed` and `ToolObservation`: what a runner can do, and how it builds, lists and runs cases and where its results go |
| `language` | the `Language` and `Builds` traits, `Languages` (the registry the CLI fills) and `CaseMemory`: the runner and hooks a language crate adds for the targets it runs |
| `opened` | `Plan` and `Opened`: the test files that keep an earlier result, what the tool's recorder is told, and what came of it. `Plan::join` splits both between the parts of a target |
| `machine` | the `Machine` and `Share` traits, `WorkCheck`, `memory_width`, `LoadWatch`, `Seen` and the `OVER_FULL_*` limits: the run's share of the machine, which the CLI fills from the queue, and how loaded the machine was while it ran |
| `database` | the `Databases` and `Session` traits and `Copy`: the test databases that a target's cases run on, which the CLI fills from the broker |
| `session` | `run`, `Request`, `Report`, `TargetReport`, `StepReport`, `NoWork`, `ReusedPass`, `exit_of`, `run_redactor`, `start_budget`, the fail-fast types (`Stopped`, `Phase`, `Move`, `CaseOutcome`, `NativeStop`, `TargetCompletion`), `PartReport`, `StopReason`, and `graph`, the readiness of steps and targets in one frozen selection |
| `judge` | `driver` (`drive`, `Driven`, `Event`, `CaseEvent`), `evidence` (`Evidence`, `Pressure`), `verdict` (`decide`, `Verdict`, `Judged`, `CaseStatus`, `TargetStatus`, `Why`) and `mask` (`shown`, `mask_diagnostic`), which hides secrets after the verdict is decided |
| `case` | `CaseId`, `CaseResult`, `Reported` and `proves_zero_retry_pass`; `junit` (`parse`, `read_copy`), a strict JUnit XML reader; `trx` (`parse`), a strict reader of the report that .NET test tools write; `output::Output`, a bounded prefix of a case's own output |
| `command` | `CommandRunner`, `JUNIT_PLACEHOLDER` and `whole_end`: any program judged by its exit status, with or without a JUnit report; `per_file` for a file-grain target's inventory and arguments, and `gradle` for Gradle's daemon choice |
| `process` | `Launcher`, `Finished`, `Ended`, `Captured`, `NativeCase`, `GRACE` and `finish_case_group`: start a target's children in its slice, log every line with secrets hidden, and kill a tree that runs past its cap or outlives its child; `redact::Redactor` and `busy`, the CPU time a target's slice charged |
| `pinned` | `Tool`, `Archive`, `Found`: a program fastgate brings itself, one pinned version, fetched once into the home's `tools/` and checked against a hash in the code. `Tool::get` never fails a run. It knows nothing of what a tool is for, so any crate above this one can pin another |
| `placement` | `Placement`: where a target's build outputs went, on disk or in a RAM directory |
| `width` | `split`, `leaf_width`, `test_width` and `TooWide`: how a lease's threads split across the targets ready to start |
| `records` | `Ledger`, which answers for a single case from an earlier run, or starts it and records what it opens. `Starts` and `Ran` are what a runner gives it, and `Told` is what the report says of the kept cases |
| `verdict_cache` | `Run`, `Scope`, `Reload` and `Notes`: the run's reused verdicts, which never replace the runner's judgment, and the check that now and then runs one of them fresh. `Check`, `Checked`, `Clean` and `covered` keep the passes of checks that no runner makes, such as a typecheck |

`junit`, `driver` and `verdict` are also at the crate root, with `CaseId`, `CaseResult`, `Reported`, `CaseStatus`, `TargetStatus` and `Why`.

The `test-retirement` feature lets a fixture shorten the retirement grace. The `test-scratch` feature turns on `fastgate-exec/test-scratch`, so a test build takes scratch from the fixture runtime.

## Depends on

- `fastgate-exec`, for supervised children: scopes and slices, bounded capture, retirement, write usage, the run's guard and scratch.
- `fastgate-workspace`, for the run config (`Run`, `RunKind`, `PerFile`, the default timeout) and the Git repo a declared verdict reads.
- `fastgate-cache`, for the inputs and verdict keys behind `verdict_cache`, and for what is known of single cases.
- `fastgate-opens`, for the form of what a case opened.
- `fastgate-store`, for the home, project IDs and the text log each target writes.
- `fastgate-base`, for the `FASTGATE_*` variable names, the safe file reads and the secret-name rule its redactor reads.
- `fastgate-diag`, because every fault is a `Diagnostic` and every exit code comes from it.
- `quick-xml`, for the JUnit reader.
- `strsim`, for the closest case names shown when a name filter matches nothing.
- `serde` and `serde_json`, for the contract types that serialize and the verdict cache's proof.
- `tempfile`, for a producer's working folder in the run's scratch, which goes when the producer ends.

## Tests

Unit tests sit beside the code: the verdict table in `src/judge/verdict/tests/`, the JUnit reader's in `src/case/junit/tests.rs`, and others in `src/session/graph/tests.rs`, `src/folder/tests.rs`, `src/machine/tests.rs` and `src/width/tests.rs`. Whole runs with real runners are tested through the CLI, in `crates/interface/cli/tests/execution/` and `tests/runners/`.

Run them with `./ctl test fastgate`, or from `fastgate` with `../scripts/common/memory-scope.sh -- cargo test -p fastgate-run`.
