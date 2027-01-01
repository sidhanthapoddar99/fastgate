# Flaky and slow tests

fastgate warns when a test passes slowly. A test that hangs still meets the same hard deadline. A test that needs a retry follows the rules below.

## A test that passed only after a retry

The code is FG6016. Find out why the first attempt failed, and do not hide the retry. Such a pass is never stored, so the group runs again next time.

| Tests | What fastgate does |
|---|---|
| Rust | one attempt for each test, except for one that failed beside extra tests. It runs again without them (next section) |
| pytest | a file that fails beside others may run once more, in the project's own order. When it passes there, the run is green with the warning |
| CTest | a test that fails beside others runs once more alone. Later runs keep it apart |
| a `custom` with `report` | a test that its JUnit report shows with a retry is red: `flakyFailure`, `flakyError`, `rerunFailure`, `rerunError`, or a `fastgate.retries` property above zero |

For a `custom` check that copies `reporters/vitest-retries.mjs`, use Vitest 5.1 or newer. Vitest 3 cannot load that reporter. On Vitest 4 a test that passed only on retry can look like a clean pass. This limit applies only to the copied JUnit reporter.

## Tests that fail only when many run at once

Tests can share something that carries only so many of them: the connections of a server, a range of ports, a lock file, a licence, the limit of a web service. While cores are idle, fastgate starts more Rust tests than the run has threads, so such a limit can be reached with fastgate and not with plain `cargo test`. Nothing has to be set for this:

1. A test that fails, or reaches its time limit, beside extra tests runs once more without them. If it fails again, the group is red. A crash is red at once.
2. If it passes, that alone proves nothing, because the first try can have changed a service. So the same `run` or `gate` runs the whole group once more without extra tests, and only that result counts. The warning FG6016 names the tests. A service that is kept between runs and has no `refresh` still holds what the first try left there. If only the first use of such a service can fail, look at the named test, because the second run can't show it.
3. The group then runs without extra tests for 7 days, or until its settings change. `fastgate why api.unit` says until when. A green run that used about half of the memory it may have, or more, puts the end off, because extra tests can double the tests at once. If fastgate can't save that, for example on a read-only cache folder, the result still counts. The warning then says so, and the next run starts extra tests again.

Extra tests can also use up the memory of a run. It is then stopped, and the same `run` or `gate` runs once more by itself (FG8038). When fastgate can't give it more memory, that is on half the threads, and the group goes without extra tests from then on, as in step 3. If the second try is stopped too, the command ends with exit 3 and FG8024: run it again. Only a run that is stopped without extra tests too gets fewer threads.

Repair the cause, because without extra tests a group whose tests wait a lot can take almost twice as long: raise the limit of what they share, or set `at-once` in the service (`18_resources.md`) to what it can carry. `parallel: false` in the group is the last way out, because its tests then run one after another.

FG6052 with exit 3 means that fastgate could not run the group once more by itself. Run it again.

## A test that passes only sometimes

Run it many times with `--no-cache`:

```sh
for i in $(seq 20); do fastgate run core.unit --case 'core parser::reads_a_line' --no-cache || break; done
```

Without `--no-cache` only the first run starts the test. Each later one answers from that pass, and its line says `reused from the last pass, nothing ran`. Twenty such answers are one run. Add it too when you ask whether a test passes alone, because the pass of the whole group says only that it passed among the others.

## A test that ran over its time limit

| Code | Exit | Meaning | Do |
|---|---|---|---|
| FG6011 | warning | the test passed over its limit and the pass can be reused | check its usual time before changing the limit |
| FG6023 | 3 | it timed out while the machine was too full, or its time is missing | run it again when the machine is quieter. It is neither a pass nor a failure |
| FG6025 | 3 | a recipe or a command of a service ran over its own `limit` | read its log before you change a limit |

With `case-limit: 30s`, a pass in 35s is green. FG6011 names the test, the 35s and the 30s limit. The warning says when the time is a saved result or only an upper bound. A native Rust test still running after 90s is stopped, sooner if the group runs out of time. Raising `case-limit` also delays that stop.

`fastgate times` lists the slowest tests with their newest time, the median and the 95th percentile. `fastgate times api.unit --slowest 5` narrows it. When you do not know yet what takes the time, start with `fastgate analyze` (`19_analyze.md`).

## A test that hangs

`app.unit waits for the build` means the Rust tests need Cargo to finish, including any wait for its lock. The group’s `has run` comparison starts after the build.

A run and a gate name a test that goes on far over its usual time: more than twice that time, and at least 10 seconds over it. It is only a message, and nothing is stopped for it.

```text
fastgate run: web.unit: orders::waits_for_a_reply has run 2m03s, usually within 400ms
```

`fastgate queue`, the log and `--json` (`running[].targets[].late`) say it too. When the run is stopped, or meets its `limit`, the report names each test that had not ended: `ran until the stop: …`. Rust, pytest, Vitest, Jest, Go and CTest name the test, a `custom` with `each` the file, and the others only the group.

Do not wait for the time limit. Run that test alone with `--case`, and look for what it waits for: a lock, a port, a reply that never comes. A test that is slow by nature needs no setting, because its usual time grows with its passes.

## Suggestions for a faster suite

`fastgate improve` lists what would make the project's runs faster, with the largest potential saving first (`19_analyze.md` § What is worth doing). With `--json`, each current suggestion in `tracked` has a `message` and a `next` command. Run and gate reports show the open warnings and omit suggestions. Neither changes a verdict. At a terminal a person sees new or worsening problems after the verdict. Set `show-insights: false` to hide those hints.

Use `fastgate analyze` to see what got slower. For a check such as `api.unit`, run `fastgate analyze trend api.unit` to see when its time changed. A busy machine can make a few runs take longer.

| Code | It says | Do |
|---|---|---|
| FG6910 | one test decides when the group ends | split that test, or make it faster |
| FG6915 | the time of a check or test varies widely | check for waits and setup that depends on machine load |
| FG6918 | one group takes a minute or more, and its time spreads over several parts | cut it into several groups along the parts that it names, so a change runs only the one that it reaches |
| FG6920 | the setup of the tests takes more time than the tests | give the fixture that it names a wider scope, or make it cheaper |
| FG6921 | a `limit` or `case-limit` in the config is ten times what the tests need | write the value that it names |
| FG6922 | a group was never red in 100 runs or more | no reason to delete it. Read what it guards, tell the user, and propose `when: asked` only when that seldom changes |

FG6923 to FG6930 name tests that write a lot, miss their pass or can never keep one, Rust packages that are built again and again, and Rust builds that use no RAM (`19_analyze.md` § What the tests themselves cost). A check that is red and green at the same commit is listed too: compare setup and inputs of both runs before you call the test unsteady.

`fastgate improve set <ID> <status>` says where you stand (`03_commands.md` § Reading results afterwards).
