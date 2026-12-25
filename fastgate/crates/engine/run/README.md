# fastgate-run

Runs a list of targets and judges them: the runner contract a language crate fills, the process tree each target runs in, the reconciling of results with the cases selected, and the budget each case is judged on.

`session::run` runs the targets. Each target goes through `driver::drive`, which takes any `contract::Runner` and gathers its evidence. `verdict::decide`, the one place a verdict is decided, turns that evidence into one status per case and per target. This crate names no language: the CLI registers each language crate's hooks.

## Public API

| Module | What it gives |
|---|---|
| `contract` | `Runner`, `RunCtx`, `Capabilities`, `Grain`, `Schedule`, `CasePriority`, `Listing`, `Filter`, `ResultSink`, `Report`, `RunEnd`, `Executed` and `ToolObservation`: what a runner can do, and how it builds, lists and runs cases and where its results go. `judged_rows` and `judged_cases` say which cases must give a result, and `SkipCounts` when one that skipped itself must too |
| `language` | the `Language` and `Builds` traits, `Languages` (the registry the CLI fills) and `CaseMemory`: the runner and hooks a language crate adds for the targets it runs |
| `machine` | the `Machine` and `Share` traits, `WorkCheck`, `memory_width`, `LoadWatch`, `Seen` and the `OVER_FULL_*` limits: the run's share of the machine, which the CLI fills from the queue, and how loaded the machine was while it ran |
| `session` | `run`, `Request`, `Report`, `TargetReport`, `StepReport`, `NoWork`, `ReusedPass`, `exit_of`, `run_redactor`, `start_budget`, the fail-fast types (`Stopped`, `Phase`, `Move`, `CaseOutcome`, `NativeStop`, `TargetCompletion`), `PartReport`, `StopReason`, and `graph`, the leaves of one frozen selection |
| `judge` | `driver` (`drive`, `Driven`, `Event`, `CaseEvent`), `evidence` (`Evidence`, `Pressure`), `verdict` (`decide`, `Verdict`, `Judged`, `CaseStatus`, `TargetStatus`, `Why`) and `mask` (`shown`, `mask_diagnostic`), which hides secrets after the verdict is decided |
| `case` | `CaseId`, `CaseResult` and `Reported`; `junit` (`parse`, `read_copy`), a strict JUnit XML reader; `trx` (`parse`), a strict reader of the report that .NET test tools write; `output::Output`, a bounded prefix of a case's own output |
| `command` | `CommandRunner`, `JUNIT_PLACEHOLDER` and `whole_end`: any program judged by its exit status, with or without a JUnit report; `per_file` for a file-grain target's inventory and arguments, and `gradle` for Gradle's daemon choice |
| `process` | `Launcher`, `Finished`, `Ended`, `Captured`, `Said`, `NativeCase`, `Copy` (the variables that bind one launch to a copy of its service) and `finish_case_group`: start a target's children in its slice, log every line with secrets hidden, and kill a tree that runs past its cap or outlives its child. `Launcher::ask` asks a tool a short question as a plain child, and under the guard where that gives no answer; `redact::Redactor` and `busy`, the CPU time a target's slice charged |
| `placement` | `Placement`: where a target's build outputs went, on disk or in a RAM directory |
| `width` | `leaf_width` and `useful_width`: the most threads a target can use; `Load`: how many it asks the run's table for, by its part of the run's work; `test_width` |
| `verdict_cache` | `Run`, `Scope`, `Reload` and `Notes`: the run's reused verdicts, which never replace the runner's judgment, and the check that now and then runs one of them fresh. `Filters` says which cases a run with a name filter keeps to; the pass of the whole target answers for them by the runner's own rule, or a pass of the same choice does. `Check`, `Checked`, `Clean` and `covered` keep the passes of checks that no runner makes, such as a typecheck. Beside the passes, `verdict_cache/graph.rs` tells the project's run graph of each start, failure and result, and `verdict_cache/graph/compared.rs` lays what the graph would have answered beside what the passes did |

`junit`, `driver` and `verdict` are also at the crate root, with `CaseId`, `CaseResult`, `Reported`, `CaseStatus`, `TargetStatus` and `Why`.

The `test-retirement` feature lets a fixture shorten the retirement grace. The `test-scratch` feature turns on `fastgate-exec/test-scratch`, so a test build takes scratch from the fixture runtime.

## Depends on

- `fastgate-schedule`, for `Allowance`, the memory that a run's share says its work has.
- `fastgate-exec`, for supervised children: scopes and slices, bounded capture, retirement, write usage, the run's guard and scratch.
- `fastgate-workspace`, for the run config (`Run`, `RunKind`, `PerFile`, the default timeout) and the Git repo a declared verdict reads.
- `fastgate-cache`, for the inputs and verdict keys behind `verdict_cache`.
- `fastgate-store`, for the home, project IDs and the text log each target writes.
- `fastgate-base`, for the `FASTGATE_*` variable names, the safe file reads and the secret-name rule its redactor reads.
- `fastgate-diag`, because every fault is a `Diagnostic` and every exit code comes from it.
- `quick-xml`, for the JUnit reader.
- `strsim`, for the closest case names shown when a name filter matches nothing.
- `serde` and `serde_json`, for the contract types that serialize and the verdict cache's proof.
- `tempfile`, for a producer's working folder in the run's scratch, which goes when the producer ends.

## Tests

Unit tests sit beside the code: the verdict table in `src/judge/verdict/tests/`, the JUnit reader's in `src/case/junit/tests.rs`, and others in `src/session/graph/tests.rs`, `src/folder/tests.rs`, `src/machine/tests.rs` and `src/width/tests.rs`. Whole runs with real runners are tested through the CLI, in `crates/interface/cli/tests/execution/` and `tests/runners/`.

Run them with `fastgate run engine` from the repo root, or by hand from `fastgate` with `cargo test -p fastgate-run` under the repository's memory guard, which `AGENTS.md` names.
