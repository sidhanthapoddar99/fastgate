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
| `gate` | `rungs`, each with `name`, `status`, `exit_code`, `elapsed_ms` and `details`; `rungs_without_unit`; `lease`, null when stored passes answered every rung; `vulnerabilities` with `verdict` (`passed`, `red` or `unknown`), `findings` per severity and `line`. A gate can exit 1 or 3 for the packages while every rung passed, so read this field too. A rung that ran command units lists them in `details.commands.targets`, each with its `name` and, when it reused its pass, `reused`. When the gate was stopped after a test had failed and before its rung had ended, that rung is `failed` and `details.failed_before_stop` lists each such `target` with its first failed `case` (from 0.8.0). On the typecheck rung, `details.lint_credit` names the files that a lint Clippy unit's pass covered, and on both rungs `details.waived` the files that `[gate.without-paths]` leaves unchecked. `always_run_reused` lists the targets with `cache-inputs = "never"` that answered from a gate of the last 24 hours. `always_run_again` lists those that ran although they have such an answer, with `because`, the units that had to run |
| `vulnerabilities` | `vulnerabilities`, with `verdict`, the findings with their advisory, severity and fixed version, `unknown` with what settles each one, and `not_checked` |
| `lint`, `typecheck` | `units`, each with `name`, `tool`, `status`, `version` and `findings`. `lease`, `threads` and `memory_bytes` are the grant, null when stored passes answered every unit. `checkers` maps each selected TypeScript unit to its checker. `waited_for_build_in` on a Clippy unit names the folder where it waited for another Cargo build |
| `check --reads` | `reads`, with optional `unclassified` (opened paths without a verified input key), `files` (each with `path`, `git`, `counted_on_linux` for eligibility and `place`), `lines` (each with `file`, `section`, `line` and `paths`), `complete` and `run`. `folders` holds the totals the watch `listed`, found `eligible` and `watched`, and `roots` the same per top-level folder. `discovery_truncated` and `lost_events` say why an audit is incomplete: the folder walk stopped early, or an event queue overflowed. Act on `lines` only when `complete` is true |
| `plan` | `run_exit`: 3 when nothing changed, 0 when paths changed but none selects a test, null when targets would run. `targets[].reasons[]` say why each target was chosen: `kind` is for example `boundary`, `every-target` (a file that every target counts, such as a `.gitignore`), `compiled-in` (its last build read the file), or `ignored-declared`, `ignored-moved`, `ignored-linked` or `ignored-reach` for a file that Git ignores |
| `why` | `explanation.selection` and `explanation.cache` with `state` and `why`. A lint, format or typecheck unit has no test selection, so its `explanation` is null and the top-level `cache` holds its last decision, or null when it has none. A TypeScript unit also has `checker` |
| `status --machine` | the live runs and the queue; `commands.listed` says whose runs the list holds (`project`) and how many (`limit`). In `queue.running[]`, `cpu_threads` is the cores that the run uses now, and `threads` is its share: how many threads, such as tests, it may start at once. The share is no hard limit, because a test can start programs of its own, so 8.8 cores beside a share of 8 is no fault. From 0.8.0, a gate lists its targets there as a run does, and each unit of its lint, typecheck and check rungs that is left to run, with its `rung`, which a test target does not have. From 0.8.0, `targets[].late` lists what of a target has gone on far over its usual time, the longest first: `test` (absent when nobody knows which test it is), `started_ms`, `usual_ms` (absent with no history), `cap_ms` and `not_back`, how many of the target's tests have not ended. It is absent when nothing is late. From 0.8.0, `steps[]` lists the scripts that the targets of a running run need, each once, with `name`, `state`, `started_ms` and `ended_ms`, and `targets[].needs` names those of one target. From 0.8.0, a run that ended has the same in `commands.runs[].graph`: `scripts[]` with their start, time and wait, `targets[]` with `needs` (absent when nobody recorded it) and `first_red_ms`, `units[]`, what a gate's lint, typecheck and check did one by one, and `folder_wait_ms`. `graph` is absent for a run that a fastgate before 0.7.3 made, because it recorded none of this. From 0.8.0, `commands.runs[].targets[].why_ran` says why a target ran though an earlier pass could have answered it. From 0.7.1 `threads_max` is the most it asked for, `filter` the `--filter` or `--case` it was given, and `usual_ms` the usual time of runs with the same filter, null when none is known |
| `analyze` | `read`, the runs it was made from and how many lack a number, and `summary` with `cost`, `stages`, `waits`, `results`, `targets` and `longest`, and `findings` with `first`, `more` and `temporary`. Each finding has `rule`, `target`, `kind`, `time_ms`, `counted_before_ms`, `message`, from 0.8.0 `title`, the same in a few words with the target first, `evidence`, `sure` (`measured`, `at_most`, `likely`), `why` and `next`, a command as a list. Each time in `summary` is `{"ms", "recorded", "unknown"}`: `ms` is null when no part was measured, and with `unknown` above 0 it is at least that. With `recorded` below `unknown` do not use it |
| `analyze run` | `run` with `about`, `cost`, `stages`, `behind`, `end`, `targets`, `reused`, `units`, `usual`, `failures` and `later`, and `kept` with the paths of the report and log |
| `analyze compare` | `comparison` with `targets` and `commands` for two periods or versions, each with `pairs[]`: `time_ms`, `core_ms` and `threads_used`, each with `before`, `after`, `by` and `verdict` (`less`, `more`, `no_clear_difference`, `too_few_runs`). `runs` instead for two run IDs, where `verdict` is null when the two are not alike |
| `analyze trend` | `trends[]`, one for each project and command that ran the target, with `days`, `versions`, and `time_turns`, `core_turns` and `threads_turns`, the days on which it changed |
| `analyze reuse` | `reuse` with `reused`, `saved`, `ran`, `reasons[]` (each with `why`, null when not recorded, `changed`, `times`, `time`, `core` and `names`), `chosen`, the runs of chosen cases, `gates_unstated`, the gates that do not name their units, and `targets[]`, where `kind` is `test` or the gate's step |
| `analyze graph` | `graph` with `runs` and `unstated`, the runs that say what the run graph would have done and those that do not, `results` and `kinds[]` with `both_reuse`, `both_run`, `only_passes_reuse`, `only_graph_reuses` and `not_compared` (each `times`, `time`, `core`), `started` with `all` and `compared`, `avoided`, `ended[]`, `reasons[]`, and `red[]`, every target and check that the graph had a green result for and that ended red |
| `analyze time` | `time` with `by`, `cost`, `in_all` and `rows`, each with `name`, `session`, `runs`, `failed`, `share`, `cost`, `stages` and `written` as `{"bytes", "recorded", "unknown"}`. By target the rows are in `targets`, as in `analyze`, each with `whole`, one green run of all its cases |
| `analyze machine` | `machine` with `waits`, `longest`, `beside.at_once[]` (6 stands for 6 or more) and `memory.rows[]` with `granted_bytes`, `held_bytes` and `held_share`, each with `middle`, `low` and `high`, the usual spread |
| `analyze failures` | `failures` with `causes[]`, each with `runs`, `time`, `cases`, `worktrees`, `first`, `last` and `cause`, and `both_ways[]`, the targets that were red and green in one state |
| `improve` | `tracked[]`, the suggestions, each with `time_ms`, what the runs of `period` can win by it at most. When it is null, `no_time` says why: `closed`, `older` or `unknown`. From 0.8.0 each also has `to_do`, what it asks for in a few words, and `changes[]` is the list that a person reads: one entry for each target and cause with `title`, `time_ms` and `suggestions`, the ids that answer it. `left_out` in an entry is `not_found` or `no_gain`, and null for one in the list |
| `resources status`, `resources gc` | `resources`, what this home holds, and `elsewhere`, services that another fastgate home of the account left |
| `uninstall` | `uninstall`, with `result`, `items` and `left`. `active_runs` and `kept_services` name what stops the removal: end the runs, and run `fastgate resources gc` for the services |
| `export` | `path` of the zip, `bytes`, `parts`, `redactions`, `left_out`, `note` and `read_before_sending` |
| `--version` | `program` and `version` |

The fields of `run` in detail:

| Field | Holds |
|---|---|
| `short_id` | from 0.7.1, the run's ID that a person sees and copies, for `fastgate analyze run` and `fastgate why --run`. Also in a gate's document, in the `report` that `fastgate last --json` gives, and in each run of `fastgate status --machine --json`. Absent when nothing of the run was kept, as in a project without a home |
| `fastgate` | from 0.7.1, the version of fastgate that made the document of a run or a gate. In `fastgate queue --json` and `fastgate status --json`, each run that goes on has the version it runs with; a run of an older fastgate has none |
| `verdict.state` | `green`, `red`, `could_not_run` or `no_work` |
| `verdict.reason` | why the run is not green, in one line |
| `verdict.targets` | the counts `selected`, `passed`, `failed`, `not_run`, `no_tests` and `reused` |
| `failures[]` | `target`, `case`, `why`, `cause`, `location`, `rerun` and `log` of each failed case |
| `failures[].left_running` | for a case that left processes running: `waited_ms`, how long the run waited for them beside the case's own time, `program`, the file name of the program that the first of them runs, such as `node`, and `stopped`, whether fastgate had to stop them. Make the test end what it starts |
| `next_action` | the next move, when there is one. `kind` is `fix` (with `location`), `rerun` (with `command`), `wait` or `setup` |
| `targets[]` | each target's `name`, `status`, `cases`, `log`, and `cache.why` for why it was reused or ran |
| `targets[].cache.changed` | the parts of the key that differ from the last decision in this checkout, or in the worktree that `cache.compared_with` names when this one has no earlier run on record. `cache.changed_environment` holds the names of the variables |
| `run_graph`, also of `lint` and `typecheck` | from 0.8.1, how often the project's run graph would have done the same as the kept passes, which alone decide: `both_reuse`, `both_run`, `only_passes_reuse`, `only_graph_reuses`, `not_compared` and `wrong_greens`. Absent when the graph was asked about nothing |
| `targets[].cache.graph` | from 0.8.1, that comparison for one target: `result`, one of the first five names above, and `why` the graph would have run it or could not be asked. `origin` is the run whose result it would have given. With `only_graph_reuses`, `saw` says what the passes saw and the graph did not. For a target that ran although the graph would have answered it, `afterwards` says how it ended: `same`, `other_cases` (with `others`), `red`, `wrong_green` (red over the same files) or `unknown` |
| `targets[].cache.preparation` | a shared preparation note can give the `step`, `outcome`, changed `paths` and `remedy`. Look for the same note in `explanation.cache.preparation` from `why` |
| `cases.overlap`, for the run and for each target | how many of the passed and failed cases an earlier target of the run had judged too: the same ID, runner and folder. The other counts include them. Absent when there is none, null when fastgate did not keep the case IDs |
| `targets[].idle_ms` | at least this long no process of the target used a CPU after it started. It can include lock waits |
| `steps[].started_ms` | from 0.7.3, when the step started, in milliseconds since 1970. With `wall_ms` it says which steps ran side by side |
| `targets[].proof`, `targets[].parts[].proof`, and `proof` of each lint and typecheck unit | from 0.7.3, what the result rests on, for tools that compare runs: `work`, one hash of the command, tools, settings, variables and input files, `build` (`group`, `whole` or `alone` for a Rust target), `evidence`, one hash of the other files that the pass rests on, `checked` (`stored`, `reused`, `red` or `not_stored`, with `checked_why`), and `first_red_ms`, when the first red result was sure. null always means that it is not known. To learn why something ran again, read `cache.why` instead |
| `targets[].others_wait_ms` | so long the target ran nothing and waited for others in its run: for a test slot, a build or memory. Absent when it is not known |
| `targets[].broker_wait_ms` | so long at least one of its cases waited for a place at the database broker. Other cases may have run meanwhile |
| `targets[].in_run_queue_ms`, `targets[].in_run_queue_reason` | the time from the run's grant to the target's start, and what it waited for last: `setup` (the first targets), `threads`, `memory` (the run's memory was taken), `copies` (every copy that a kept service's `max-copies` allows was taken) or `serial`. Absent for a reused target |
| `targets[].broker_wait_ms` | for a target with a database, how long it waited while it ran for a turn on the test database server that other fastgate commands held: the broker's own connections, or another run's build of the same template. The run's status line shows the sum as `database broker wait`. Such a wait never fails a run |
| `targets[].left_running` | the longest wait for a process that the target left running, with `waited_ms`, `program` and `stopped` as in `failures[].left_running`, and `case` when a case of it left the process. With `stopped: true` the target is not green, because the process may not have finished its work. With `false` it ended by itself after a second or more, and only the time was lost |
| `targets[].start_wait`, `steps[].start_wait` | from 0.7.1, how long its commands waited until the machine had room to start them: `waited_ms`, and `why` with the numbers, such as `available memory is 1.2 GiB, below the memory floor of 1.5 GiB`. No command's time or time limit holds the wait. `phases` holds the part in which another command of the target ran. A target's `wall_ms` holds the part after the target's start. Lint and typecheck units have the field too, and their `millis` leaves the wait out. Absent when nothing waited for a second. Nothing is wrong with the target: `fastgate queue` shows what holds the memory |
| `targets[].compiler_jobs` | from 0.7.1, for a Rust target that built: `start`, the compiler jobs its build started with, and `most`, the most it had while it ran. A slow build with a small `most` was narrow because the run had few threads or little memory. With a small `start` and a larger `most`, the run got more while it built. Absent when the target made no build of its own, such as one that used another target's |
| `targets[].file_lock` | on Linux, a file lock the target was seen waiting on: `device_inode`, `waiter_pid`, `holder_pid`, and `holder_target` when the holder is a live target of the run, else null |
| `widths` | from 0.8.0, what the run held of the machine from its first wait to its end, also in a gate's document. A gate that was stopped at its memory limit and asked once more shows both rounds, one after the other. `entries[]` has one entry for the wait, one for the start and one for each change of its threads: `kind` (`waited`, `started` or `changed`), `at_ms` since the command began, and `threads` and `memory_bytes` from then on. `queue_saw` is what the queue counted beside the run when it decided this, in cores: `granted`, the threads that the other runs hold, `busy`, the cores that they really use, `starting`, the threads of runs that have just begun, and `others`, the cores that programs outside fastgate use. For the wait it is the average. A run that waited or stayed narrow while `granted` was high and `busy` low waited for threads that nobody used. `queue_saw` is null where the queue was not looked at, as when a run gives threads back, and a number in it is null where nothing was measured. At most 100 entries are kept, and `left_out` counts the rest. null for a run inside another run, and absent when nothing of the run was kept |
| `reserve` | the reserve in force for this command: `cpu`, `memory` (null means the automatic amount) and `memory_floor`, from the home config or `--set reserve.*` |
| `admission` | the grant the run started under: `run_id` (the run that owns it, which is the outer run for a nested one), `threads`, `memory_bytes`, and the `reserve_threads`, `reserve_memory_bytes` and `memory_floor_bytes` that applied then. null when the run needed no grant, as when every target reused its pass |

In a gate, the `details` of the test rung hold the fields of `run`. `verdict` and `next_action` are there only when the rung did not pass. Measurements such as `phases`, `effective_width` and `idle_ms` can be null. For a split target, `effective_width` counts the CPU time of the parts that ran. A reused part adds no work. If every part reused its pass or a part ran without a CPU reading, the target’s width is unknown.

## The event stream

`fastgate run --events` prints JSON Lines while the run goes. Each line has an `event`: `start`, `wait`, `first_failure` or `summary`.

Only `summary` holds the verdict: its `report` is the final run document. A stream that ends without a `summary` has no verdict, for example after an interrupt, so treat it as not run. `fastgate schema run-events` prints the schema.
