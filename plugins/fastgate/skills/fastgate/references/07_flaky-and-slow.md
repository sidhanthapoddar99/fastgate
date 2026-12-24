# Flaky and slow tests

fastgate fails a test that passes only after a retry, or that runs over its time limit, and names one that hangs while the run goes on. A check that passes only sometimes, or only on an idle machine, proves nothing.

## A case that passed only after a retry

The code is FG6016. Find out why the first attempt failed, and do not hide the retry. A pass with a retry is never stored, so the target runs again next time.

| Target | What a retry does |
|---|---|
| `rust` | fastgate gives each case one attempt |
| `pytest` | a file that fails beside other files may run once more, in the project's own order. If it passes there, the run is green with an FG6016 warning. A retry by a pytest plugin counts too |
| `cmake` | a test that fails beside others runs once more alone, after the files the first call made in its working folder in fastgate's build folder are removed (the run log names them). If it passes there, the run is green with an FG6016 warning, and later runs keep that test apart: one at a time, beside the others when the project lets two calls of CTest share nothing, and after them once it failed beside them a second time |
| `command` with `junit = true` | a case with a retry in the JUnit report fails the run, exit 1 |

In a JUnit report, a case counts as retried when it has a `flakyFailure`, `flakyError`, `rerunFailure` or `rerunError` element, or a `fastgate.retries` property above zero.

The built-in runners need no reporter. When you run Vitest as a `command` with `junit = true`, its JUnit report does not show retries. Ask the user for a fastgate checkout then, copy `fastgate/reporters/vitest-retries.mjs` into the project, and pass `--reporter=./vitest-retries.mjs` to `vitest run`. It needs Vitest 5.1 or newer: Vitest 3 cannot load it, and with Vitest 4 a test that passed on a retry shows as a plain pass.

## A case that passes only sometimes

Run it many times with `--no-cache`:

```sh
for i in $(seq 20); do fastgate run core --case 'core parser::reads_a_line' --no-cache || break; done
```

Without `--no-cache` only the first run starts the case. Each later one answers from that pass, and its line says `reused from the last pass, nothing ran`. Twenty such answers are one run. The same holds for `--filter`, and for a whole target. It also holds for a case whose name is another one in each run, such as a pytest parameter made from a random number: the same filter answers from its last green run, although a fresh run might find no such case.

Add it too when you ask whether a case passes alone. The pass of the whole target says that the case passed among the others, and one that needs what another case left behind can still fail by itself.

## A case that ran over its time limit

| Code | Exit | Meaning | Fix |
|---|---|---|---|
| FG6011 | 1 | the case passed, but over its limit | make the case faster, or split it. Or set `budget` on the target |
| FG6023 | 3 | the case ran over its limit while the machine was too full | run it again when the machine is quieter. It is neither a pass nor a failure |

`02_config.md` § Time limits has the defaults. `fastgate times` lists the slowest cases with their newest time, the one before it, the median and the 95th percentile. `fastgate times <target> --slowest 5` narrows it. When you do not know yet which target or run takes the time, start with `fastgate analyze` (`19_analyze.md`).

A preparation step has its own `timeout`. FG6025 names the exceeded limit and the step log. Check that log before changing any test budget. A step that timed out does not get the shared preparation retry.

## A test that hangs

From 0.8.0, a run and a gate name a test that goes on far over its usual time: more than twice that time, and at least 10 seconds over it. The usual time is the one that 19 of 20 of its passes stayed within. A test with no history is named after a tenth of its time limit, and after 10 seconds at the earliest. It is only a message: fastgate stops and fails nothing for it, and the time limit stays as it is.

```text
fastgate run: web: orders::waits_for_a_reply has run 2m03s, usually within 400ms
```

The run says it once per target when it begins, and again in the progress line that comes each minute. A gate's line begins with `fastgate gate:`. The run's log, `fastgate queue` and `fastgate status --machine` say it too, and in their JSON it is `running[].targets[].late`. When the run is stopped, or the target meets its `timeout`, the report has a note for each test that had not ended: `ran until the stop: web: orders::waits_for_a_reply, for 14m02s, usually within 400ms`. A gate that is stopped names the unit of its lint, typecheck or check rung that had not ended in the same way: `ran until the stop: lint clippy, for 1m12s`.

| Runner | What it can name |
|---|---|
| `rust`, `pytest`, `vitest`, `jest`, `go`, `cmake` | the test |
| `command` with `per-file` | the file |
| `bun`, `dotnet`, `unity`, any other `command`, and the doctests of `rust` | the target, and how many of its tests are not back, by the number its last run had |

When you see such a line, do not wait for the time limit. Run that test alone with `--case`, and look for what it waits for: a lock, a port, a reply that never comes. A test that is slow by nature needs no setting, because its usual time grows with its passes. Lower the target's `timeout` when a hang there costs too much.

## Suggestions for a faster suite

`fastgate run --json` and `fastgate gate --json` can hold an `insights` array with codes FG6910 to FG6922, such as one case that decides how long the whole target takes. Each one has the `target`, a `message` that says what was found, the numbers in `evidence`, and a `next` command.

- FG6918 advises splitting a test target whose median run takes a minute or more and whose case time spreads over several groups (a test program, file or package, with the first `::` part of the case's name). Its message names the largest groups and the time each holds. The same target's FG6912 and its gate's FG6913 fold into it, with their numbers under `group_` and `gate_` in `evidence`. Split along the groups it names, one target per group, so a change reruns only the group it reaches.
- From 0.8.0, FG6919 names a test target whose `[database.<name>]` runs on an image built for Alpine, which fastgate knows from the server's own `version()`. The Debian image of the same version needs less processor time. Before you change it, look for tests that expect text in Alpine's order: Debian sorts in another one, and `initdb-args = ["--locale=C.UTF-8"]` keeps it (`02_config.md` § A fresh database for each case). fastgate does not see a server that a resource file starts, so look at its image yourself.
- From 0.8.1, FG6910 names the test that a target waits for at its end, as at least 5 full runs saw it: how often it ended last, and how long it ran on after every other test. `evidence.alone_ms` is that time, and a split wins at most this much of a run. Without it, as for .NET, for Bun and for a command that reports its tests at its end, the code is an estimate from the times of the tests.
- From 0.8.1, FG6920 names a target whose tests spend more time on their setup than on themselves, with the costliest fixture and how often it was set up. Give that fixture a wider scope or make it cheaper. Only pytest, Vitest and Jest say what a setup took. Silence about another runner says nothing of its setup.
- From 0.8.1, FG6921 names a `timeout` or `budget` that the project wrote itself and that is at least ten times what the last 10 full runs or more needed, with its file and line and the value to write. `fastgate improve` counts for it only the runs of the last 7 days that ran into the limit. Without one it stands under `left out:`, and `--all` lists it.
- From 0.8.1, FG6922 names a test target with no red run in at least 100 full runs over 7 days or more, and what it costs in a week. It is no reason to delete a test: a target that never fails may guard what matters the most. Say so to the person who asks, read what the target guards, and propose `selection = "opt-in"` only when that seldom changes. fastgate cannot run a single test less often, so it names targets only.
- `fastgate improve` lists each suggestion the store follows, with an id, a status, how many gate refreshes saw it and, while a gate still finds it, its message. One that stopped keeps its row with its key, such as `FG6918:test:cli-tests:`. From 0.7.1 its `time` is what the runs of the last 7 days could win by it at most, and the most comes first (`19_analyze.md` § What is worth doing). From 0.8.0 the list has one entry for one target and one cause: the time, what `fastgate analyze` found about it, and under it each suggestion that answers it, with its id, its status and its command. Work on one of them, because their times are the same time and do not add up. What the last gate no longer found and what has no measured gain is only counted in the line `left out:`, and `--all` lists it. `fastgate status --machine --json` carries the id, key, status and counts under `insights.projects[].tracked`.

- A suggestion never changes the verdict or the selection.
- From 0.8.0 the Improve page of `fastgate tui` is one list of what to change first: the suggestions of `fastgate improve`, the findings of `fastgate analyze` and the build folders that no run used for a week, the most time first and then the most disk room. The numbers and the entries are those of `fastgate improve`, and Details list every way to change what a row names, each with its status and its command. `Tab` goes to the next way, and `x` moves its status, which saves it as `fastgate improve set` does. `l` shows what is left out. A finding that no suggestion answers has no status.
- `show-insights = false` under `[general]` hides them in the terminal.
