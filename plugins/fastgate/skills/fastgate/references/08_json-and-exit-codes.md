# `--json` output, the event stream, and exit codes

Parse `--json` instead of the text, because the text is for people and may change.

## Use the result in a script

Branch on the exit code, or on `exit_code` in the document. They are always the same number.

| Exit | Meaning |
|---|---|
| 0 | everything asked for passed |
| 1 | a check ran and failed |
| 2 | bad usage or config: fix the command line or `fastgate.toml` |
| 3 | a check could not run or could not be judged, so nothing is known about it |
| 70 | fastgate itself crashed |
| 130 | the run was interrupted |

- Keep 3 apart from 0 and 1. If you map 3 to 0, you report a pass that nobody proved. If you map it to 1, you send people to fix a test that never ran.
- Do not branch on `verdict.state`, because it is `could_not_run` for exit 2 and for exit 3.
- Do not count `failures` to find out whether a run failed. A build that fails has exit 1 and an empty `failures` list, and its cause is in `verdict.reason`.
- Warnings never change the exit code. A change outside the selected boundaries can yield `no_work` and exit 0. Check the selected count before reporting test coverage.

```sh
fastgate run --changed main --json > "$out"; code=$?      # $out: a file outside the project
jq -r '.verdict.reason' "$out"                              # why it is not green
jq -r '.diagnostics[] | "\(.code) \(.cause)"' "$out"        # each error and warning
```

## The document

With `--json`, every command prints one JSON document on stdout. An error is a document too, with `ok: false`. `fastgate help json` lists the fields that every document has. `fastgate schema <command>` prints the full schema of one, such as `fastgate schema run`.

A run that ends before any test starts leaves out fields such as `failures` and `targets`. So read `exit_code` and `diagnostics` first, because they are always there.

| Command | Fields an agent reads |
|---|---|
| every command | `ok`, `exit_code`, `diagnostics` (each with `code`, `severity`, `cause`, `location`, `next`), `next` |
| `run` | `verdict`, `next_action`, `failures`, `targets`, `log` |
| `gate` | `rungs`, each with `name`, `status`, `exit_code`, `elapsed_ms` and `details`; `rungs_without_unit`; `lease` |
| `lint`, `typecheck` | `units`, each with `name`, `tool`, `status`, `version` and `findings` |
| `check --reads` | `reads`, with `files` (each with `path`, `git`, `counted_on_linux` and `place`), `lines` (each with `file`, `section`, `line` and `paths`), `complete` and `run` |
| `plan` | `run_exit`: 3 when nothing changed, 0 when paths changed but none selects a test, null when targets would run |
| `why` | `explanation.selection`, and `explanation.cache` with `state` and `why` |
| `--version` | `program` and `version` |

The fields of `run` in detail:

| Field | Holds |
|---|---|
| `verdict.state` | `green`, `red`, `could_not_run` or `no_work` |
| `verdict.reason` | why the run is not green, in one line |
| `verdict.targets` | the counts `selected`, `passed`, `failed`, `not_run`, `no_tests` and `reused` |
| `failures[]` | `target`, `case`, `why`, `cause`, `location`, `rerun` and `log` of each failed case |
| `next_action` | the next move, when there is one. `kind` is `fix` (with `location`), `rerun` (with `command`), `wait` or `setup` |
| `targets[]` | each target's `name`, `status`, `cases`, `log`, and `cache.why` for why it was reused or ran |
| `cases.overlap`, for the run and for each target | how many of the passed and failed cases an earlier target of the run had judged too: the same ID, runner and folder. The other counts include them. Absent when there is none, null when fastgate did not keep the case IDs |

In a gate, the `details` of the test rung hold the fields of `run`. `verdict` and `next_action` are there only when the rung did not pass. Measurements such as `phases` and `effective_width` can be null. For a split target, `effective_width` counts the CPU time of the parts that ran. A reused part adds no work. If every part reused its pass or a part ran without a CPU reading, the target’s width is unknown.

## The event stream

`fastgate run --events` prints JSON Lines while the run goes. Each line has an `event`: `start`, `wait`, `first_failure` or `summary`.

Only `summary` holds the verdict: its `report` is the final run document. A stream that ends without a `summary` has no verdict, for example after an interrupt, so treat it as not run. `fastgate schema run-events` prints the schema.
