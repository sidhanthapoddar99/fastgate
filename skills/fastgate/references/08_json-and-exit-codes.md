# `--json` output, the event stream, and exit codes

Parse fastgate's documents instead of its text, because the text is for people and may change. `fastgate help json` and `fastgate help exit-codes` are the program's own pages.

## The document every command prints

With `--json`, every command prints one JSON document on stdout and nothing else. Every diagnostic is inside it, so stdout and stderr merged still parse. Without `--json` the output is text, piped or not; fastgate never switches format by itself.

Every document starts with the same envelope:

| Field | Meaning |
|---|---|
| `schema_version` | the document shape's version |
| `command` | the command path, such as `"config show"` |
| `ok` | true only when `exit_code` is 0 |
| `exit_code` | the process exit code |
| `diagnostics` | each error and warning: `code`, `severity`, `exit_class`, `title`, `cause`, `location`, `next`, `notes`, and `rendered`, the text form |
| `next` | commands that usually follow |

The command's own fields sit beside the envelope. An error is the document itself, with `ok: false`. Fields are only ever added, so ignore fields and enum values you do not know. A removed or renamed field raises `schema_version`.

`fastgate schema` lists the commands that have a JSON Schema, and `fastgate schema <command>` prints one, such as `fastgate schema run`. `fastgate help --json` prints every command, flag, default and example.

## The fields an agent reads most

| Command | Fields |
|---|---|
| `run` | `verdict.state` (`green`, `red`, `could_not_run`, `no_work`), `verdict.targets` (counts: `selected`, `passed`, `failed`, `cached`, `not_run`, `no_tests`), `verdict.first_failure`, `next_action`, `failures`, `log`. `effective_width`, `waiting_share` and `phases` are null when a target was stopped at work, as fail-fast does after the first failure, because nobody knows what it used |
| `gate` | `rungs` holds each rung's `name`, `status`, `exit_code`, `elapsed_ms` and `details`. The gate runs selected checks fresh. A test rung that did not pass has the `verdict` and `next_action` of `run` in its `details`. Its `phases` and `lease` fields describe the work it admitted. |
| `lint`, `typecheck` | `units`: each with `name`, `tool`, `status`, `version`, `findings` |
| `--version` | `program` and `version` |

`next_action` is the run's next move when it has one. Its `kind` is `fix` (with a `location`), `rerun`, `wait` or `setup`. A failed case has a `location` when its output names a file of the project.

## The event stream

`fastgate run --events` streams JSON Lines on stdout while the run goes, one record per line with `event` and `seq`:

| `event` | Carries |
|---|---|
| `start` | the run has begun |
| `wait` | why the queue blocks the run |
| `first_failure` | the earliest reported failure, with a location or a rerun command |
| `summary` | the final run document in `report`, with the exit code |

`wait` and `first_failure` are provisional. Only `summary` holds the verdict. A stream that ends without `summary` has no verdict, for example after an interrupt; treat it as not run. `fastgate schema run-events` prints the record schema.

## Exit codes

The six exit codes and their meanings are the table in `SKILL.md` § Exit codes. Two rules sit on top of them:

- Any part that did not run makes the exit 3, even when the rest passed, because a check that could not run is never reported as passed.
- Warnings never change the exit code.

Each command's `--help` lists its own reasons for each code.

A caller must keep 3 apart from 0 and 1. Mapping 3 to 0 reports a pass nobody proved; mapping it to 1 sends people to fix a test that never ran.
