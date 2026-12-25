# fastgate-diag

Holds the one error type every fastgate crate returns, the registry of its stable codes, and the shared model of tool findings, unit verdicts and their text and SARIF reports.

## Public API

| Item | What it gives |
|---|---|
| `Diagnostic` | one occurrence of a problem: its `Code`, `Severity`, cause, optional `Location`, next command and notes. Built with `error`, `warning` and `io`, then `at`, `next` and `note`; `exit_code` and `next_command` read it back |
| `Result<T>` | the result every crate returns, with the diagnostic boxed |
| `Code` | one registered code: its `FG` id, `ExitClass`, title, the long form `fastgate explain` prints, and an optional next command |
| `ExitClass`, `Severity` | the exit class of a code (1 failed, 2 usage, 3 could not run, 70 crashed) and whether a diagnostic is an error or a warning |
| `Location` | a file, with an optional line, column and dotted config key |
| `exit_code` | the worst exit code among a list of diagnostics, or 0 when there are only warnings |
| `codes` | one module per area, each with its own range: `cli` `FG1xxx`, `config` `FG2xxx`, `git` `FG3xxx`, `select` `FG4xxx`, `home` `FG5xxx`, `run` `FG6xxx`, `db` `FG7xxx`, `queue` `FG8xxx`, `lint` `FG9xxx`. Each module lists its codes in `ALL`; `all` lists every live code, and `find` searches every area and the retired list. A code nothing raises any more moves to the private `retired` module, which keeps its id, title and exit class and says in its long form that it is retired and what it meant, so `fastgate explain` still answers for it and its id is never reused. The command's test `commands::raised_codes` fails for a live code that no crate raises |
| `findings::finding` | `Finding`, `Level`, `Fix` and `Place`: the one shape every tool's report is read into; `lexical` and `slashed` normalise the paths a tool reports |
| `findings::result` | `UnitResult` and `Status`: one unit's verdict, which cannot change apart from its evidence. `Evidence`, `Invocation` and `InvocationExit` build a verdict from a tool's run; `findings_fit` checks that findings match the files a batch supplied |
| `findings::report` | `Summary` (the totals and the exit class), `problems`, `text` and `write_text`: what lint, format and typecheck print |
| `findings::sarif` | `log`, `uri` and `VERSION`: the findings as SARIF 2.1.0, one run per unit; a unit that did not run is marked as not executed |

`Finding`, `Fix`, `Level`, `Place`, `Summary`, `Status` and `UnitResult` are also at the root of `findings`.

## Depends on

No workspace crate.

- `serde`, because diagnostics, codes, findings and unit results serialize into the `--json` documents.
- `serde_json`, for the SARIF log.
- `jsonschema` (tests only), to check a SARIF log against the SARIF 2.1.0 schema.

## Tests

Unit tests sit beside the code: the diagnostic's in `src/lib.rs`, the code registry's range and uniqueness check, and the check that a retired id is never defined again, in `src/codes.rs`, and the findings', report's and SARIF writer's in their own files under `src/findings/`. The integration tests are in `tests/findings_outputs.rs`; they check unit evidence and SARIF output against the schema in `tests/fixtures/sarif-schema-2.1.0.json`.

Run them with `fastgate run shared` from the repo root, or `fastgate run shared --filter <part of a name>` for some, or by hand from `fastgate` with `cargo test -p fastgate-diag` under the repository's memory guard, which `AGENTS.md` names.
