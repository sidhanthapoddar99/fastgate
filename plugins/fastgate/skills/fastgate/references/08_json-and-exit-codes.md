# `--json` output, the event stream, and exit codes

Parse `--json` instead of the text, because the text is for people and may change.

**Check `schema_version` before reading a command document.** Version 2 removes `merge.gate` and `plan.rung`. Run events stay at version 1. The final event’s `report` uses command version 2.

- In `fastgate doctor --json` and `fastgate run --json`, `ram_cache` replaces `ram_builds`. For example, read `.ram_cache.rust.units_in_ram` in a run. The run’s `recipes` array holds step records.
- In `fastgate status --machine --json`, `.status.machine.ram_cache.occupied_bytes` replaces `.status.machine.ram_build_bytes`. The same cache object appears at `.ram_cache` in `fastgate queue --json`. Each total already includes `rust` and `recipes`. Future writes have their own `reserved_growth_bytes`. An absent measurement is unknown.
- After an upgrade, `fastgate last` can say that an older fastgate made the latest run. Run the check again for a current report. `last --failed` skips older reports. Analysis and report drafts cannot use their details. Existing passes remain reusable. Failure output from either version still counts in `improve`.

When `fastgate run --json` finds no configured tests, `no_work` is `no_tests`. A target that listed zero tests has `untested: []` and zero selected cases. A nonempty `untested` lists packages built for a change that reached no tests. Neither stores a pass.

In `fastgate status --machine --json`, read the version from `.status.fastgate`. History and command records also use `fastgate`. Machine samples use `fastgate_cpu` and `fastgate_memory`. Update readers together with the CLI. These fields have no aliases.

## Read a memory wait

In `fastgate queue --json`, `queue.running[].thread_sharing` is optional. For a queue command, `follows_jobs` says whether it can change its job count. `returned` and `for_runs` name the last release and the run IDs that could use it. A later grant can differ. Read `thread_use.allowed_now` for the current width.

In `fastgate queue why 1a2d3c41fa6-129781-0 --json`, read `why[0].waiting.memory_detail`. The same optional object appears on `queue.waiting[]` in queue and machine status documents. Older versions and unrelated waits can omit it.

All sizes are bytes. Each of `minimum` and `preferred` equals its runner part (`minimum_runner` or `preferred_runner`) plus `services`. Subtract `reusable` once to find the extra memory. Read `limit` for the reason, `per_thread` for the initial estimate when known, and `available` and `floor` for host headroom.

Sum `holders[].counted`. With `budget: false` this is the still-promised amount (`reason.charged` on a floor wait). With `budget: true` it counts full reservations. Each holder has `kind`, `name`, `promised`, `used`, `reusable` and `left_ms`. A null reading or estimate is unknown. A service stays on, an offer is for an earlier ticket, and outside use includes unattributed memory. Never add outside use to the promises.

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
fastgate run --delta main --json > "$out"; code=$?      # $out: a file outside the project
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
| `kind` | what sort of check it is: `lint`, `types`, `tests`, `checks`, the words of `--only` |
| `rung` | the same in the queue, where a group of tests has none: `lint`, `typecheck`, `check` |

A run that ends before any test starts leaves out fields such as `failures` and `targets`. So read `exit_code` and `diagnostics` first, because they are always there.

| Command | Fields an agent reads |
|---|---|
| every command | `ok`, `exit_code`, `diagnostics` (each with `code`, `severity`, `cause`, `location`, `next`), `next` |
| `run` | `verdict`, `next_action`, `failures`, `targets`, `kinds`, `log`, `warnings` and `warnings_ignored`. One shape holds for every run, of one test or of the whole project. Its fields stand in the tables below |
| `secrets` | `secrets` holds `verdict`, `findings` with `path`, `line`, `rule`, `sure`, `place` and `fingerprint`, plus `accepted` and `unknown` with `why` and `way_out`. `closed` lists private files fastgate did not open. `left_out` lists files Betterleaks could not read even under a plain name, with or without `--all`. The document never holds the key |
| `vulnerabilities` | `vulnerabilities`, with `verdict`, the findings with their advisory, severity and fixed version, `unknown` with what settles each one, and `not_checked`. A finding with `certain: false` that is not in `unknown` is a step with a loose version, such as `v4`, and changes no exit |
| `check --reads` | `reads`, with optional `unclassified` (opened paths without a verified input key), `files` (each with `path`, `git`, `counted_on_linux` for eligibility, `program` for a program in Cargo's build folder that nothing counts, and `place`), `lines` (each with `file`, `section`, `line` and `paths`), `complete` and `run`. `folders` holds the totals the watch `listed`, found `eligible` and `watched`, and `roots` the same per top-level folder. `discovery_truncated` and `lost_events` say why an audit is incomplete: the folder walk stopped early, or an event queue overflowed. Act on `lines` only when `complete` is true |
| `plan` | `kinds`, the kinds that it was asked for, and `targets[]`, each with its `kind`. `run_exit`: 0 when a run would have nothing to check, null when checks would run. `targets[].reasons[]` say why each check was chosen: `kind` is for example `boundary`, `every-target` (a file that every check counts, such as a `.gitignore`), `compiled-in` (its last build read the file), `ignored-declared`, `ignored-moved`, `ignored-linked` or `ignored-reach` for a file that Git ignores, or `not-green`: the check was not green when it last ran in this checkout |
| `why` | `explanation.selection` and `explanation.cache` with `state` and `why`. `own_slots` is there only while a group runs without extra tests, and says until when (`07_flaky-and-slow.md`). For a lint, format or type check, `--delta HEAD` fills `explanation.selection` with the reasons for the current choice. Without `--delta`, `explanation` is null. The top-level `cache` still holds the last decision, or null when it has none. A TypeScript check also has `checker` |
| `status --machine` | the live runs and the queue; `commands.listed` says whose runs the list holds (`project`) and how many (`limit`). In `queue.running[]`, `thread_use` and `memory_use` say what the run may use and does use, as in `fastgate queue --json` (`06_queue-and-status.md` § Threads and memory), and `past[]` the same over time. `cpu_threads` and `threads` are the same numbers as `thread_use.busy` and `thread_use.allowed_now`. What a run is allowed is no hard limit, because a test can start programs of its own, so 8.8 busy of 8 allowed is no fault. A run of several kinds lists each lint, type or own check that is left to run too, with its `rung`, which a group of tests does not have. `targets[].late` lists what of a check has gone on far over its usual time, the longest first: `test` (absent when nobody knows which test it is), `started_ms`, `usual_ms` (absent with no history), `cap_ms` and `not_back`, how many of the check's tests have not ended. It is absent when nothing is late. `steps[]` lists the scripts that the checks of a running run need, each once, with `name`, `state`, `started_ms` and `ended_ms`, and `targets[].needs` names those of one check. A run that ended has the same in `commands.runs[].graph`: `scripts[]` with their start, time and wait, `targets[]` with `needs` (absent when nobody recorded it) and `first_red_ms`, `units[]`, what its lint, type and own checks did one by one, and `folder_wait_ms`. `graph.builds[]` has the builds that served more than one check, with `made_by`, `packages`, `status`, `start_ms`, `wall_ms`, `cpu_ms` and `users[]`, each with its `waited_ms`, and is absent when it was not recorded; and `commands.runs[].targets[].held` says what a check waited for before its start: `queued_ms`, `queued_for` and `room_ms`. `commands.written[]` adds up what the checks wrote, for every project together (`project` is null) and for each one: over the last 7 days and on each day, with `ssd_bytes`, `ram_bytes`, `reused_bytes` and `cached`, the part that caching kept off the SSD. `commands.builds[]` counts the Cargo builds of a day by why they kept out of RAM (`ram_skipped`, null for those in RAM). `commands.runs[].targets[].why_ran` says why a check ran though an earlier pass could have answered it. `threads_max` is the most it asked for, `filter` the `--filter` or `--case` it was given, and `usual_ms` the usual time of runs with the same filter, null when none is known. `commands.runs[].grant_threads` is what a run started on, and `commands.runs[].allowed_threads` what it had from then to its end: the `least`, the `most`, and `thread_ms`, each number of threads times how long it had them. It is absent when nobody knows how the threads changed |
| `analyze` | `read`, the runs it was made from and in `lacking` how many lack a number, and `summary` with `cost`, `stages`, `waits`, `results`, `targets` and `longest`, and `findings` with `first`, `more` and `temporary`. Each finding has `rule`, `target`, `kind`, `time_ms`, `counted_before_ms`, `message`, `title`, the same in a few words with the check first, `evidence`, `sure` (`measured`, `at_most`, `likely`), `why` and `next`, a command as a list. Each time in `summary` is `{"ms", "recorded", "unknown"}`: `ms` is null when no part was measured, and with `unknown` above 0 it is at least that. With `recorded` below `unknown` do not use it. `cost.held` is the threads that the runs were allowed times how long they had them, each number of threads for its own time, without the wait in line. `cost.utilisation` is the part of it that was processor time of the checks. A run that does not say how its threads changed is in neither, and `read.lacking.threads` counts such runs |
| `analyze run` | `run` with `about`, `grant`, `cost`, `stages`, `behind`, `end`, `targets`, `reused`, `units`, `usual`, `failures` and `later`, and `kept` with the paths of the report and log. In `grant`, `threads` is what the run started on, and `threads_used` and `threads_allowed` are averages over its time after the wait in line, as in the report of a run |
| `analyze compare` | `comparison` with `targets` and `commands` for two periods or versions, each with `pairs[]`: `time_ms`, `core_ms` and `threads_used`, each with `before`, `after`, `by` and `verdict` (`less`, `more`, `no_clear_difference`, `too_few_runs`). `runs` instead for two run IDs, where `verdict` is null when the two are not alike |
| `analyze trend` | `trends[]`, one for each project and command that ran the check, with `days`, `versions`, and `time_turns`, `core_turns` and `threads_turns`, the days on which it changed |
| `analyze reuse` | `reuse` with `reused`, `saved`, `ran`, `reasons[]` (each with `why`, null when not recorded, `changed`, `times`, `time`, `core` and `names`), `chosen`, the runs of chosen cases, `runs_unstated`, the older runs that do not name their checks, and `targets[]`, where `kind` is `test`, `lint`, `typecheck` or `check` |
| `analyze time` | `time` with `by`, `cost`, `in_all` and `rows`, each with `name`, `session`, `runs`, `failed`, `share`, `cost`, `stages` and `written` as `{"bytes", "recorded", "unknown"}`. By check the rows are in `targets`, as in `analyze`, each with `whole`, one green run of all its cases |
| `analyze machine` | `machine` with `waits`, `longest`, `beside.at_once[]` (6 stands for 6 or more) and `memory.rows[]` with `granted_bytes`, `held_bytes` and `held_share`, each with `middle`, `low` and `high`, the usual spread |
| `analyze failures` | `failures` with `causes[]`, each with `runs`, `time`, `cases`, `worktrees`, `first`, `last` and `cause`, and `both_ways[]`, the checks that were red and green in one state |
| `analyze code` | `project` (the checkout folder name without a config), `period`, `commits`, `code` and `tests` with `files`, `lines`, `grew`, `last_week` and `weeks[]`. Each entry in `places[]` has `path`, `part`, `lines`, `changes`, `grew` (null if unknown), `weeks[]` and `wait_ms` (null without a config or below five measurements). The top-level `line_share` and `change_share` are fractions of the whole. In `pairs[]`, divide `together` by the smaller of the two `changes` counts. Check `unread` and `history_since_ms` for gaps. All timestamps use Unix milliseconds |
| `improve` | `warnings[]` and `warnings_ignored`, below. `writes[]`, `rebuilds[]` and `misses[]` are what the tests themselves cost (`19_analyze.md` § What the tests themselves cost). `ram[]` names Rust builds that skip the RAM cache: `reason` when a budget is set, and `config` with the line to write and `may_save_bytes`, an estimate, when none is. `tracked[]` holds every entry, ignored ones too: `id`, `level` (`warning` or `suggestion`), `status`, and `ignored` with `reason`, `by`, `on` and `cost` when somebody ignored it. Each suggestion has `time_ms`, the most it could save over the runs of `period`. When that is null, `no_time` is `closed` or `unknown`. Each also has `to_do`, what it asks for in a few words. The list a person reads is `changes[]`, one entry for each check and cause with `title`, `time_ms` and `suggestions`, the ids that answer it. `left_out` in an entry is `not_found` or `no_gain`, and null for one in the list |
| `resources status`, `resources gc` | `resources`, what this home holds, and `elsewhere`, services that another fastgate home of the account left |
| `uninstall` | `uninstall`, with `result`, `items` and `left`. `active_runs` and `kept_services` name what stops the removal: end the runs, and run `fastgate resources gc` for the services |
| `export` | `path` of the zip, `bytes`, `parts`, `redactions`, `left_out`, `note` and `read_before_sending` |
| `--version` | `program` and `version` |

`warnings[]` of `run`, `doctor` and `improve` holds the open warnings of the project, each with `id`, `code`, `level`, `subject`, `cost` (`{"bytes": 4300000000}`, `{"ms": 1200}`, `{"files": 3}` or null), `ignored_at`, `cause` and `next`. `ignored_at` is the cost when somebody ignored it, and stands only on one that costs twice as much since. `warnings_ignored` counts the ignored ones. In `diagnostics`, a warning that is ignored has `"ignored": true`.

`targets[]` of a run is one flat list of every check that it took, in the order lint, types, tests, own checks. Each has `name`, `kind`, `status`, `wall_ms` and, when a stored pass answered it, `reused`. A lint, format or type check that fastgate runs itself also has `tool`, `version`, `findings` and the counts of its files: `files` supplied, `checked` for those the tool says it read, and `unknown` when it gave no list or count for some. `waited_for_build_in` on a Clippy check names the folder where it waited for another Cargo build.

`kinds[]` says what each kind came to:

| Field | Holds |
|---|---|
| `name` | `lint`, `types`, `tests` or `checks` |
| `status`, `exit_code` | `passed`, `failed`, `could_not_run`, `interrupted`, `no_work` or `not_run` |
| `elapsed_ms` | its time, null when the run held tests alone |
| `no_unit`, `left_out` | `no_unit` when the project has no check of the kind, and `left_out` when `gate.without` says so |
| `lint_credit` | the files that a lint Clippy check's pass covered for the type check |
| `waived`, `waived_count` | up to 100 files left unchecked on purpose, with the glob or tool in `rule`, and the full count |
| `older_failures` | each red check that no change here leads to, with its `name` and `since_ms`, when it was first not green in this checkout |
| `failed_before_stop` | when the run was stopped after a test had failed and before its kind had ended: each such `target` with its first failed `case` |
| `checkers` | the checker of each TypeScript check |

What a run says beside its checks. A run can exit 1 or 3 for the packages or a leaked key while every kind passed, so read these too:

| Field | Holds |
|---|---|
| `narrowed` | there when a name, `--only`, `--filter`, `--case` or `--delta` left something out, so the run is no full pass: `by` names the flags, `kinds` the kinds that the project has and the run did not take, `unreached` how many `checks` `of` how many the changes do not reach, and `line` the last line of the text |
| `only_when_asked` | `targets`, the checks with `when: asked` that the run left out, and `line` |
| `without_tool` | the code that no tool looked at, in `checks` and as a `line` |
| `lease` | null when stored passes answered every check |
| `vulnerabilities` | `verdict` (`passed`, `red` or `unknown`), `findings` per severity and `line` |
| `secrets` | when the project turned the check for leaked keys on: `verdict`, counts and `line`. Here `secrets.left_out` counts the files Betterleaks could not read even under a plain name |
| `always_run_reused` | the checks with `reuse: false` that answered from a run of the last 24 hours |
| `always_run_again` | those that ran although they have such an answer, with `because`, the checks that had to run |

More fields of `run`:

| Field | Holds |
|---|---|
| `short_id` | the run's ID that a person sees and copies, for `fastgate analyze run` and `fastgate why --run`. Also in the `report` that `fastgate last --json` gives, and in each run of `fastgate status --machine --json`. Absent when nothing of the run was kept, as in a project without a home |
| `fastgate` | the version of fastgate that made the document of a run. In `fastgate queue --json` and `fastgate status --json`, each run that goes on or waits has the version it runs with; a run of an older fastgate has none |
| `newer_fastgate` | a newer fastgate than the run's own is installed on this computer: `this_run`, the newer `version`, its file in `program`, and the same in words in `line`. Absent when none is known. `01_install.md` says what to do |
| `verdict.state` | `green`, `red`, `could_not_run` or `no_work` |
| `verdict.reason` | why the run is not green, in one line |
| `verdict.targets` | the counts `selected`, `passed`, `failed`, `not_run`, `no_tests` and `reused` |
| `failures[]` | `target`, `case`, `why`, `cause`, `location`, `rerun` and `log` of each failed case |
| `failures[].left_running` | for a case that left processes running: `waited_ms`, how long the run waited for them beside the case's own time, `program`, the file name of the program that the first of them runs, such as `node`, and `stopped`, whether fastgate had to stop them. Make the test end what it starts |
| `next_action` | the next move, when there is one. `kind` is `fix` (with `location`), `rerun` (with `command`), `wait` or `setup` |
| `targets[].rebuilt[]` | each Cargo build of this group that compiled a workspace package: `packages`, how many, `written_bytes`, `wall_ms`, `programs` with the size of each test program in bytes, and `cause`. Its `kind` is `edit`, with the one `package` that changed and how many `users` it has, or `git`, when no file changed and a package watches Git. `cause` is null for the first build, for several causes at once and when fastgate cannot tell. Absent when nothing was built, or when another group built it |
| `targets[].reused_program_cases` | how many cases a per-program pass answered, such as 2 of a CTest group’s 5 cases. Absent when none did. For a whole reused group use `reused.passed` once |
| `targets[]` | each check's `name`, `status`, `cases`, `log`, and `cache.why` for why it was reused or ran |
| `targets[].cache.changed_files` | the first visible changed input (`first`) and total `count` when the earlier file list can be compared. Missing detail means unknown |
| `targets[].cache.changed_tool` | `name`, `before`, `after` and `moved` when the earlier tool is known. Paths outside the project are shortened. Check `moved` because shortened names can look alike |
| `targets[].cache.changed` | the parts of the key that differ from the last decision in this checkout, or in the worktree that `cache.compared_with` names when this one has no earlier run on record. `cache.changed_environment` holds the names of the variables, and `cache.changed_search_path` the folders of `PATH` that were `added`, `removed` or `moved` |
| `cases.overlap`, for the run and for each check | how many of the passed and failed cases an earlier check of the run had judged too: the same ID, runner and folder. The other counts include them. Absent when there is none, null when fastgate did not keep the case IDs |
| `targets[].idle_ms` | at least this long no process of the check used a CPU after it started. It can include lock waits |
| `steps[].cpu_ms` | CPU time of the commands and cleanup, in milliseconds. Divide by `wall_ms` for average busy threads. For example, 15,000 CPU ms over 2,000 wall ms means 7.5 busy threads. Leave this unknown when `cpu_ms` is null or `wall_ms` is zero |
| `steps[].started_ms` | when the step started, in milliseconds since 1970. With `wall_ms` it says which steps ran side by side |
| `targets[].proof`, `targets[].parts[].proof`, and `proof` of each lint and type check | what the result rests on, for tools that compare runs: `work`, one hash of the command, tools, settings, variables and input files, `build` (`group`, `whole` or `alone` for a Rust group), `evidence`, one hash of the other files that the pass rests on, `checked` (`stored`, `reused`, `red` or `not_stored`, with `checked_why`), and `first_red_ms`, when the first red result was sure. null always means that it is not known. To learn why something ran again, read `cache.why` instead |
| `targets[].others_wait_ms` | so long the check ran nothing and waited for others in its run: for a test slot, a build or memory. Absent when it is not known |
| `targets[].in_run_queue_ms`, `targets[].in_run_queue_reason` | the time from the run's grant to the check's start, and what it waited for last: `setup` (the first checks), `step`, `threads`, `memory` (the run's memory was taken), `copies` (every copy that a service's `at-once` allows was taken), `builds` (another check of the run builds in the same folder) or `serial`. Absent for a reused check |
| `targets[].shared_builds[]` | the builds of other checks of the run that this one used: `made_by`, the check that made it, `packages` (empty means all there is), `started_ms` since 1970, `wall_ms`, `cpu_ms` (null when nothing counted it), `passed`, and `waited_ms`, how long this check waited for it. The build's time is in the `wall_ms` of its maker. Absent when it used none |
| `targets[].left_running` | the longest wait for a process that the check left running, with `waited_ms`, `program` and `stopped` as in `failures[].left_running`, and `case` when a case of it left the process. With `stopped: true` the check is not green, because the process may not have finished its work. With `false` it ended by itself after a second or more, and only the time was lost |
| `targets[].start_wait`, `steps[].start_wait` | how long its commands waited until the machine had room to start them: `waited_ms`, and `why` with the numbers, such as `available memory is 1.2 GiB, below the memory floor of 1.5 GiB`. No command's time or time limit holds the wait. `phases` holds the part in which another command of the check ran. A check's `wall_ms` holds the part after the check's start. Lint and type check checks have the field too, and their `millis` leaves the wait out. Absent when nothing waited for a second. Nothing is wrong with the check: `fastgate queue` shows what holds the memory |
| `targets[].compiler_jobs` | for a Rust group that built: `start`, the compiler jobs its build started with, and `most`, the most it had while it ran. A slow build with a small `most` was narrow because the run had few threads or little memory. With a small `start` and a larger `most`, tests held its memory when it started, or the run got more while it built. Absent when the check made no build of its own, such as one that used another check's |
| `targets[].file_lock` | on Linux, a file lock the check was seen waiting on: `device_inode`, `waiter_pid`, `holder_pid`, and `holder_target` when the holder is a live check of the run, else null |
| `fault` | A fault of fastgate itself that its own numbers show: `kind` (`internal-error`, `stopped-with-room`, `waits-alone`, `few-threads`, `slow-itself` or `slower-with-update`), `title`, `happened` with the numbers, `note`: its `state` (`open`, `reported` or `declined`), the same in words in `said`, how often and when it was `seen`, and when it was `reported` and `declined`, and `ask`: the `question` for the user, the two commands after a `yes` and the one after a `no`. `others` lists the other faults of the same run. `ask` is null unless the state is `open`, and `note` is null when nobody is to be told. Absent when there is none. `11_report.md` |
| `queue_wait` | The measured time waiting for a build folder and queue admission, for example `{"ms":95816,"kind":"floor"}`. The last reason can be null. Absent for waits under five seconds or when the duration is unknown. The sample times in `admission_waits` include earlier setup |
| `end_set_by` | what set the end of the run: `works[]` in their order, each with `kind` (`step`, `build` or `target`), its `name`, or `made_by` and `packages` for a build, and `ms`, its own time. `text` says the same in words. A run of several kinds has what set the end of each kind, one after another, but for an earlier one that took less than a second. A check that took its turn in one build folder stands after the one that built there before. To make the run shorter, look at these first. Absent when these took less than 5 seconds together, when only one work ran, when the run was stopped, and when nothing of it was kept |
| `widths` | what the run held of the machine from its first wait to its end. When a run repeats after a memory stop, both rounds appear in order. `entries[]` has one entry for the wait, one for the start and one for each change of its threads: `kind` (`waited`, `started` or `changed`), `at_ms` since the command began, and `threads` and `memory_bytes` from then on. A split grant also gives `runner_memory_bytes` and `service_memory_bytes` for that interval. `queue_saw` is what the queue counted beside the run when it decided this, in cores: `granted`, the threads that the other runs hold, `busy`, the cores that they really use, `starting`, the threads of runs that have just begun, and `others`, the cores that programs outside fastgate use. For the wait it is the average. A run that waited or stayed narrow while `granted` was high and `busy` low waited for threads that nobody used. `queue_saw` is null where the queue was not looked at, as when a run gives threads back, and a number in it is null where nothing was measured. After 100 entries a continuous increase still keeps every step. Once a change is omitted, `left_out` counts it and all later changes. `few_threads[]`, which is there only when it holds something, lists the times in which tests waited for a thread and nothing but fastgate's own count kept the run on a quarter or less of its threads: `from_ms`, `until_ms`, the `threads` it had of the `most` it may have, and at the last look the `idle` cores, the free memory and what one test uses. null for a run inside another run, and absent when nothing of the run was kept |
| `kinds[].cpu_ms` | the processor time of a lint, types or checks stage, including commands in that stage. For example, `{"name":"lint","elapsed_ms":2000,"cpu_ms":6000}` means lint kept three threads busy on average. Adding its commands' CPU time would count them twice. Absent when unmeasured and for tests, which report CPU time by target |
| `threads_used`, `threads_allowed` | how many threads the checks kept busy and how many the run was allowed, both on average over its time without the wait in line. The first divided by the second is the share of its threads that the run used. The threads can change while a run goes: with 4 for 30 s and 12 for 60 s it was allowed 9.33. `threads_used` is null when a check that ran had no CPU reading. `threads_allowed` is null when nobody knows how the threads changed: in a run inside another run and when `widths.left_out` is above 0. Both are null for a run that was granted nothing. Null never means 0 |
| `threads_maximum` | the most threads the run could ever have got, as with nothing else running. null for a run inside another run |
| `reserve` | the reserve in force for this command: `cpu`, `memory` (null means the automatic amount) and `memory_floor`, from the home config or `--set reserve.*` |
| `admission` | the grant the run started under: `run_id` (the run that owns it, which is the outer run for a nested one), `threads`, total `memory_bytes` and the `reserve_threads`, `reserve_memory_bytes` and `memory_floor_bytes` that applied then. A grant with services also names `runner_memory_bytes`, `service_memory_bytes` and `services`. null when the run needed no grant, as when every check reused its pass |

Measurements such as `phases`, `effective_width` and `idle_ms` can be null. For a check that ran in parts, `effective_width` counts the CPU time of the parts that ran. A reused part adds no work. If every part reused its pass or a part ran without a CPU reading, the check’s width is unknown.

The last line of a run says `threads 4 to 12 of 28, 58% used`: the fewest and the most threads it was allowed (`widths`), `threads_maximum`, and `threads_used` divided by `threads_allowed`. A run of several kinds leaves out the part that was used where it did not measure every check. `width 5.4` alone is `effective_width`, because nobody knows how many threads the run was allowed all the time. `effective_width` counts the wait in line too, so do not divide it by `threads_allowed`.

## The event stream

`fastgate run --events` prints JSON Lines while the run goes. Each line has an `event`: `start`, `wait`, `first_failure` or `summary`.

Only `summary` holds the verdict: its `report` is the final run document. A stream that ends without a `summary` has no verdict, for example after an interrupt, so treat it as not run. `fastgate schema run-events` prints the schema.
