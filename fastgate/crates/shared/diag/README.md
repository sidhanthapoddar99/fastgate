# fastgate-diag

Holds the one error type every fastgate crate returns, the registry of its stable codes, and the shared model of tool findings, unit verdicts and their text reports.

## Public API

| Item | What it gives |
|---|---|
| `Diagnostic` | one occurrence of a problem: its `Code`, `Severity`, cause, optional `Location`, next command and notes. Built with `error`, `warning` and `io`, then `at`, `next`, `note`, `about`, `of_check` and `costs`; `exit_code` and `next_command` read it back |
| `Result<T>` | the result every crate returns, with the diagnostic boxed |
| `Code` | one registered code: its `FG` id, `ExitClass`, title, the long form `fastgate explain` prints, and an optional next command |
| `ExitClass`, `Severity` | the exit class of a code (1 failed, 2 usage, 3 could not run, 70 crashed) and whether a diagnostic is an error or a warning |
| `Location` | a file, with an optional line, column and dotted config key |
| `level` | `Level`, and the one place that says which findings of recorded runs are warnings (`of_finding`), what is about this computer only (`of_this_computer`) and which warnings nobody can ignore, with the reason (`always_shown`) |
| `Cost`, `Ignored` | what a warning costs, in bytes, milliseconds or files, and when it doubled; who ignored an entry, when, why and at what cost |
| `exit_code` | the worst exit code among a list of diagnostics, or 0 when there are only warnings |
| `codes` | one module per area, each with its own range: `cli` `FG1xxx`, `config` `FG2xxx`, `git` `FG3xxx`, `select` `FG4xxx`, `home` `FG5xxx`, `run` `FG6xxx`, `db` `FG7xxx`, `queue` `FG8xxx`, `lint` `FG9xxx`. Each module lists its codes in `ALL`; `all` lists every code, and `find` gives the one with an id. A code nothing raises any more goes, and only its id stays, in the private `retired` module, so the id is never reused. `is_retired` asks for one, so `fastgate explain` can tell a retired id from a wrong one |
| `findings::finding` | `Finding`, `Level`, `Fix` and `Place`: the one shape every tool's report is read into; `lexical` and `slashed` normalise the paths a tool reports |
| `findings::result` | `UnitResult` and `Status`: one unit's verdict, which cannot change apart from its evidence. `Evidence`, `Invocation` and `InvocationExit` build a verdict from a tool's run; `findings_fit` checks that findings match the files a batch supplied |
| `findings::report` | `Summary` (the totals and the exit class), `problems`, `text` and `write_text`: what lint, format and typecheck print |

`Finding`, `Fix`, `Level`, `Place`, `Summary`, `Status` and `UnitResult` are also at the root of `findings`.

## Depends on

No workspace crate.

- `serde`, because diagnostics, codes, findings and unit results serialize into the `--json` documents.
- `serde_json`, for what a unit's cache and proof say in its document, and to lay out a failure's JSON message.

## Tests

Unit tests sit beside the code: the diagnostic's in `src/lib.rs`, the code registry's range and uniqueness check, and the check that a retired id is never defined again, in `src/codes.rs`, and the findings' and the report's in their own files under `src/findings/`. The integration tests are in `tests/findings_outputs.rs`; they check unit evidence and the order of findings.

Run them with `fastgate run shared` from the repo root, or `fastgate run shared --filter <part of a name>` for some, or by hand from `fastgate` with `cargo test -p fastgate-diag` under the repository's memory guard, which `AGENTS.md` names.
