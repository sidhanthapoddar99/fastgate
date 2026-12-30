# `--json` output, the event stream, and exit codes

Parse `--json` instead of the text, because the text is for people and may change.

When `fastgate run --json` finds no configured tests, `no_work` is `no_tests`. A target that listed zero tests has `untested: []` and zero selected cases. A nonempty `untested` lists packages built for a change that reached no tests. Neither stores a pass.

In `fastgate status --machine --json`, read the version from `.status.fastgate`. History and command records also use `fastgate`. Machine samples use `fastgate_cpu` and `fastgate_memory`. Update readers together with the CLI. These fields have no aliases.

## Use the result in a script

Branch on the exit code, or on `exit_code` in the document. They are always the same number.

| Exit | Meaning |
|---|---|
| 0 | everything asked for passed |
| 1 | a check ran and failed |
| 2 | bad usage or config: fix the command line or the file that the message names |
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

The names in the document are older than the words of the config, and they stay, so that scripts go on working:

| In the document | In the config |
|---|---|
| `target` | a group of tests, or a `custom` |
| `case` | one test |
| `unit` | a lint, format or type check |
| `step` | a block of a recipe, or a command of a service |
| `rung` | a part of the gate: `lint`, `typecheck`, `test`, `check` |

A run that ends before any test starts leaves out fields such as `failures` and `targets`. So read `exit_code` and `diagnostics` first, because they are always there.

| Command | Fields an agent reads |
|---|---|
| every command | `ok`, `exit_code`, `diagnostics` (each with `code`, `severity`, `cause`, `location`, `next`), `next` |
| `run` | `verdict`, `next_action`, `failures`, `targets`, `log`, and `only_when_asked` (`targets`, `line`) when a named boundary or change left out `when: asked` checks |
| `gate` | `rungs`, each with `name`, `status`, `exit_code`, `elapsed_ms` and `details`; `rungs_without_unit`; `without_tool`, the code that no tool looked at, in `checks` and as a `line`; `lease`, null when stored passes answered every rung; `vulnerabilities` with `verdict` (`passed`, `red` or `unknown`), `findings` per severity and `line`; `secrets`, when the project turned the check for leaked keys on, with `verdict`, counts and `line`. Here `secrets.left_out` counts the files Betterleaks could not read even under a plain name. A gate can exit 1 or 3 for the packages or a leaked key while every rung passed, so read these fields too. A rung that ran `custom` checks lists them in `details.commands.targets`, each with its `name` and, when it reused its pass, `reused`. When the gate was stopped after a test had failed and before its rung had ended, that rung is `failed` and `details.failed_before_stop` lists each such `target` with its first failed `case`. On the type check rung, `details.lint_credit` names the files that a lint Clippy check's pass covered, and on both rungs `details.waived` names up to 100 unchecked files with the glob or tool in `rule`. `details.waived_count` gives the full count. `always_run_reused` lists the checks with `reuse: false` that answered from a gate of the last 24 hours. `always_run_again` lists those that ran although they have such an answer, with `because`, the checks that had to run. `only_when_asked` lists in `targets` the checks with `when: asked` that the change reaches and the gate left out. `details.older_failures` of a rung lists each red check that no change here leads to, with its `name` and `since_ms`, when it was first not green in this checkout |
| `secrets` | `secrets` holds `verdict`, `findings` with `path`, `line`, `rule`, `sure`, `place` and `fingerprint`, plus `accepted` and `unknown` with `why` and `way_out`. `closed` lists private files fastgate did not open. `left_out` lists files Betterleaks could not read even under a plain name, with or without `--all`. The document never holds the key |
| `vulnerabilities` | `vulnerabilities`, with `verdict`, the findings with their advisory, severity and fixed version, `unknown` with what settles each one, and `not_checked` |
| `lint`, `typecheck` | `units`, each with `name`, `tool`, `status`, `version` and `findings`, and `commands` when `custom` checks of that kind ran. Each unit gives `files` for the files supplied, `checked` for those the tool says it read and `unknown` when it gave no list or count for some files. `waived` and `waived_count` work as in the gate, including on reuse. `lease`, `threads` and `memory_bytes` are the grant, null when stored passes answered every check. `checkers` maps each selected TypeScript check to its checker. `waited_for_build_in` on a Clippy check names the folder where it waited for another Cargo build |
| `check --reads` | `reads`, with optional `unclassified` (opened paths without a verified input key), `files` (each with `path`, `git`, `counted_on_linux` for eligibility, `program` for a program in Cargo's build folder that nothing counts, and `place`), `lines` (each with `file`, `section`, `line` and `paths`), `complete` and `run`. `folders` holds the totals the watch `listed`, found `eligible` and `watched`, and `roots` the same per top-level folder. `discovery_truncated` and `lost_events` say why an audit is incomplete: the folder walk stopped early, or an event queue overflowed. Act on `lines` only when `complete` is true |
| `plan` | `run_exit`: 3 when nothing changed, 0 when paths changed but none selects a test, null when checks would run. `targets[].reasons[]` say why each check was chosen: `kind` is for example `boundary`, `every-target` (a file that every check counts, such as a `.gitignore`), `compiled-in` (its last build read the file), `ignored-declared`, `ignored-moved`, `ignored-linked` or `ignored-reach` for a file that Git ignores, or `not-green`: the check was not green when it last ran in this checkout |
| `why` | `explanation.selection` and `explanation.cache` with `state` and `why`. `own_slots` is there only while a group runs without extra tests, and says until when (`07_flaky-and-slow.md`). For a lint, format or type check, `--changed HEAD` fills `explanation.selection` with the reasons for the current choice. Without `--changed`, `explanation` is null. The top-level `cache` still holds the last decision, or null when it has none. A TypeScript check also has `checker` |
| `status --machine` | the live runs and the queue; `commands.listed` says whose runs the list holds (`project`) and how many (`limit`). In `queue.running[]`, `cpu_threads` is the cores that the run uses now, and `threads` is its share: how many threads, such as tests, it may start at once. The share is no hard limit, because a test can start programs of its own, so 8.8 cores beside a share of 8 is no fault. A gate lists its checks there as a run does, and each check of its other rungs that is left to run, with its `rung`, which a group of tests does not have. `targets[].late` lists what of a check has gone on far over its usual time, the longest first: `test` (absent when nobody knows which test it is), `started_ms`, `usual_ms` (absent with no history), `cap_ms` and `not_back`, how many of the check's tests have not ended. It is absent when nothing is late. `steps[]` lists the scripts that the checks of a running run need, each once, with `name`, `state`, `started_ms` and `ended_ms`, and `targets[].needs` names those of one check. A run that ended has the same in `commands.runs[].graph`: `scripts[]` with their start, time and wait, `targets[]` with `needs` (absent when nobody recorded it) and `first_red_ms`, `units[]`, what a gate's other rungs did one by one, and `folder_wait_ms`. `graph.builds[]` has the builds that served more than one check, with `made_by`, `packages`, `status`, `start_ms`, `wall_ms`, `cpu_ms` and `users[]`, each with its `waited_ms`, and is absent when it was not recorded; and `commands.runs[].targets[].held` says what a check waited for before its start: `queued_ms`, `queued_for` and `room_ms`. `commands.runs[].targets[].why_ran` says why a check ran though an earlier pass could have answered it. `threads_max` is the most it asked for, `filter` the `--filter` or `--case` it was given, and `usual_ms` the usual time of runs with the same filter, null when none is known |
| `analyze` | `read`, the runs it was made from and in `lacking` how many lack a number, and `summary` with `cost`, `stages`, `waits`, `results`, `targets` and `longest`, and `findings` with `first`, `more` and `temporary`. Each finding has `rule`, `target`, `kind`, `time_ms`, `counted_before_ms`, `message`, `title`, the same in a few words with the check first, `evidence`, `sure` (`measured`, `at_most`, `likely`), `why` and `next`, a command as a list. Each time in `summary` is `{"ms", "recorded", "unknown"}`: `ms` is null when no part was measured, and with `unknown` above 0 it is at least that. With `recorded` below `unknown` do not use it |
| `analyze run` | `run` with `about`, `cost`, `stages`, `behind`, `end`, `targets`, `reused`, `units`, `usual`, `failures` and `later`, and `kept` with the paths of the report and log |
| `analyze compare` | `comparison` with `targets` and `commands` for two periods or versions, each with `pairs[]`: `time_ms`, `core_ms` and `threads_used`, each with `before`, `after`, `by` and `verdict` (`less`, `more`, `no_clear_difference`, `too_few_runs`). `runs` instead for two run IDs, where `verdict` is null when the two are not alike |
| `analyze trend` | `trends[]`, one for each project and command that ran the check, with `days`, `versions`, and `time_turns`, `core_turns` and `threads_turns`, the days on which it changed |
| `analyze reuse` | `reuse` with `reused`, `saved`, `ran`, `reasons[]` (each with `why`, null when not recorded, `changed`, `times`, `time`, `core` and `names`), `chosen`, the runs of chosen cases, `gates_unstated`, the gates that do not name their checks, and `targets[]`, where `kind` is `test` or the gate's step |
| `analyze time` | `time` with `by`, `cost`, `in_all` and `rows`, each with `name`, `session`, `runs`, `failed`, `share`, `cost`, `stages` and `written` as `{"bytes", "recorded", "unknown"}`. By check the rows are in `targets`, as in `analyze`, each with `whole`, one green run of all its cases |
| `analyze machine` | `machine` with `waits`, `longest`, `beside.at_once[]` (6 stands for 6 or more) and `memory.rows[]` with `granted_bytes`, `held_bytes` and `held_share`, each with `middle`, `low` and `high`, the usual spread |
| `analyze failures` | `failures` with `causes[]`, each with `runs`, `time`, `cases`, `worktrees`, `first`, `last` and `cause`, and `both_ways[]`, the checks that were red and green in one state |
| `analyze code` | `project` (the checkout folder name without a config), `period`, `commits`, `code` and `tests` with `files`, `lines`, `grew`, `last_week` and `weeks[]`. Each entry in `places[]` has `path`, `part`, `lines`, `changes`, `grew` (null if unknown), `weeks[]` and `wait_ms` (null without a config or below five measurements). The top-level `line_share` and `change_share` are fractions of the whole. In `pairs[]`, divide `together` by the smaller of the two `changes` counts. Check `unread` and `history_since_ms` for gaps. All timestamps use Unix milliseconds |
| `improve` | `writes[]`, `rebuilds[]` and `misses[]` are what the tests themselves cost, without an id (`19_analyze.md` § What the tests themselves cost). `tracked[]`, the suggestions, each with `time_ms`, what the runs of `period` can win by it at most. When it is null, `no_time` says why: `closed`, `older` or `unknown`. Each also has `to_do`, what it asks for in a few words, and `changes[]` is the list that a person reads: one entry for each check and cause with `title`, `time_ms` and `suggestions`, the ids that answer it. `left_out` in an entry is `not_found` or `no_gain`, and null for one in the list |
| `resources status`, `resources gc` | `resources`, what this home holds, and `elsewhere`, services that another fastgate home of the account left |
| `uninstall` | `uninstall`, with `result`, `items` and `left`. `active_runs` and `kept_services` name what stops the removal: end the runs, and run `fastgate resources gc` for the services |
| `export` | `path` of the zip, `bytes`, `parts`, `redactions`, `left_out`, `note` and `read_before_sending` |
| `--version` | `program` and `version` |

The fields of `run` in detail:

| Field | Holds |
|---|---|
| `short_id` | the run's ID that a person sees and copies, for `fastgate analyze run` and `fastgate why --run`. Also in a gate's document, in the `report` that `fastgate last --json` gives, and in each run of `fastgate status --machine --json`. Absent when nothing of the run was kept, as in a project without a home |
| `fastgate` | the version of fastgate that made the document of a run or a gate. In `fastgate queue --json` and `fastgate status --json`, each run that goes on has the version it runs with; a run of an older fastgate has none |
| `verdict.state` | `green`, `red`, `could_not_run` or `no_work` |
| `verdict.reason` | why the run is not green, in one line |
| `verdict.targets` | the counts `selected`, `passed`, `failed`, `not_run`, `no_tests` and `reused` |
| `failures[]` | `target`, `case`, `why`, `cause`, `location`, `rerun` and `log` of each failed case |
| `failures[].left_running` | for a case that left processes running: `waited_ms`, how long the run waited for them beside the case's own time, `program`, the file name of the program that the first of them runs, such as `node`, and `stopped`, whether fastgate had to stop them. Make the test end what it starts |
| `next_action` | the next move, when there is one. `kind` is `fix` (with `location`), `rerun` (with `command`), `wait` or `setup` |
| `targets[].rebuilt[]` | the Rust test programs that this run built: `programs` with the size of each in bytes, and `edited_package`, the one package that the change lies in, or null. Absent when nothing was built, or when another run built it |
| `targets[].reused_program_cases` | how many cases a per-program pass answered, such as 2 of a CTest group’s 5 cases. Absent when none did. For a whole reused group use `reused.passed` once |
| `targets[]` | each check's `name`, `status`, `cases`, `log`, and `cache.why` for why it was reused or ran |
| `targets[].cache.changed` | the parts of the key that differ from the last decision in this checkout, or in the worktree that `cache.compared_with` names when this one has no earlier run on record. `cache.changed_environment` holds the names of the variables |
| `cases.overlap`, for the run and for each check | how many of the passed and failed cases an earlier check of the run had judged too: the same ID, runner and folder. The other counts include them. Absent when there is none, null when fastgate did not keep the case IDs |
| `targets[].idle_ms` | at least this long no process of the check used a CPU after it started. It can include lock waits |
| `steps[].started_ms` | when the step started, in milliseconds since 1970. With `wall_ms` it says which steps ran side by side |
| `targets[].proof`, `targets[].parts[].proof`, and `proof` of each lint and type check | what the result rests on, for tools that compare runs: `work`, one hash of the command, tools, settings, variables and input files, `build` (`group`, `whole` or `alone` for a Rust group), `evidence`, one hash of the other files that the pass rests on, `checked` (`stored`, `reused`, `red` or `not_stored`, with `checked_why`), and `first_red_ms`, when the first red result was sure. null always means that it is not known. To learn why something ran again, read `cache.why` instead |
| `targets[].others_wait_ms` | so long the check ran nothing and waited for others in its run: for a test slot, a build or memory. Absent when it is not known |
| `targets[].in_run_queue_ms`, `targets[].in_run_queue_reason` | the time from the run's grant to the check's start, and what it waited for last: `setup` (the first checks), `step`, `threads`, `memory` (the run's memory was taken), `copies` (every copy that a service's `at-once` allows was taken), `builds` (another check of the run builds in the same folder) or `serial`. Absent for a reused check |
| `targets[].shared_builds[]` | the builds of other checks of the run that this one used: `made_by`, the check that made it, `packages` (empty means all there is), `started_ms` since 1970, `wall_ms`, `cpu_ms` (null when nothing counted it), `passed`, and `waited_ms`, how long this check waited for it. The build's time is in the `wall_ms` of its maker. Absent when it used none |
| `targets[].left_running` | the longest wait for a process that the check left running, with `waited_ms`, `program` and `stopped` as in `failures[].left_running`, and `case` when a case of it left the process. With `stopped: true` the check is not green, because the process may not have finished its work. With `false` it ended by itself after a second or more, and only the time was lost |
| `targets[].start_wait`, `steps[].start_wait` | how long its commands waited until the machine had room to start them: `waited_ms`, and `why` with the numbers, such as `available memory is 1.2 GiB, below the memory floor of 1.5 GiB`. No command's time or time limit holds the wait. `phases` holds the part in which another command of the check ran. A check's `wall_ms` holds the part after the check's start. Lint and type check checks have the field too, and their `millis` leaves the wait out. Absent when nothing waited for a second. Nothing is wrong with the check: `fastgate queue` shows what holds the memory |
| `targets[].compiler_jobs` | for a Rust group that built: `start`, the compiler jobs its build started with, and `most`, the most it had while it ran. A slow build with a small `most` was narrow because the run had few threads or little memory. With a small `start` and a larger `most`, tests held its memory when it started, or the run got more while it built. Absent when the check made no build of its own, such as one that used another check's |
| `targets[].file_lock` | on Linux, a file lock the check was seen waiting on: `device_inode`, `waiter_pid`, `holder_pid`, and `holder_target` when the holder is a live check of the run, else null |
| `queue_wait` | In a run or gate, the measured time waiting for a build folder and queue admission, for example `{"ms":95816,"kind":"floor"}`. The last reason can be null. Absent for waits under five seconds or when the duration is unknown. The sample times in `admission_waits` include earlier setup |
| `end_set_by` | what set the end of the run, also in a gate's document: `works[]` in their order, each with `kind` (`step`, `build` or `target`), its `name`, or `made_by` and `packages` for a build, and `ms`, its own time. `text` says the same in words. A gate has what set the end of each rung, one after another, but for an earlier rung that took less than a second. A check that took its turn in one build folder stands after the one that built there before. To make the run shorter, look at these first. Absent when these took less than 5 seconds together, when only one work ran, when the run was stopped, and when nothing of it was kept |
| `widths` | what the run held of the machine from its first wait to its end, also in a gate's document. When a run or gate repeats after a memory stop, both rounds appear in order. `entries[]` has one entry for the wait, one for the start and one for each change of its threads: `kind` (`waited`, `started` or `changed`), `at_ms` since the command began, and `threads` and `memory_bytes` from then on. `queue_saw` is what the queue counted beside the run when it decided this, in cores: `granted`, the threads that the other runs hold, `busy`, the cores that they really use, `starting`, the threads of runs that have just begun, and `others`, the cores that programs outside fastgate use. For the wait it is the average. A run that waited or stayed narrow while `granted` was high and `busy` low waited for threads that nobody used. `queue_saw` is null where the queue was not looked at, as when a run gives threads back, and a number in it is null where nothing was measured. At most 100 entries are kept, and `left_out` counts the rest. null for a run inside another run, and absent when nothing of the run was kept |
| `reserve` | the reserve in force for this command: `cpu`, `memory` (null means the automatic amount) and `memory_floor`, from the home config or `--set reserve.*` |
| `admission` | the grant the run started under: `run_id` (the run that owns it, which is the outer run for a nested one), `threads`, `memory_bytes`, and the `reserve_threads`, `reserve_memory_bytes` and `memory_floor_bytes` that applied then. null when the run needed no grant, as when every check reused its pass |

In a gate, the `details` of the test rung hold the fields of `run`. `verdict` and `next_action` are there only when the rung did not pass. Measurements such as `phases`, `effective_width` and `idle_ms` can be null. For a check that ran in parts, `effective_width` counts the CPU time of the parts that ran. A reused part adds no work. If every part reused its pass or a part ran without a CPU reading, the check’s width is unknown.

## The event stream

`fastgate run --events` prints JSON Lines while the run goes. Each line has an `event`: `start`, `wait`, `first_failure` or `summary`.

Only `summary` holds the verdict: its `report` is the final run document. A stream that ends without a `summary` has no verdict, for example after an interrupt, so treat it as not run. `fastgate schema run-events` prints the schema.
