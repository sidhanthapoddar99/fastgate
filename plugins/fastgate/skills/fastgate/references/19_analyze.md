# What the kept runs say: `fastgate analyze`

From 0.7.1, `fastgate analyze` adds up the runs fastgate kept, and `fastgate analyze run <ID>` tells everything about one of them. Both read records that are already there, so they start no test, change nothing and answer in about a second or less. Use them instead of opening logs one by one.

## When to use it

| Question | Command |
|---|---|
| Where did the time of this project's runs go this week? | `fastgate analyze` |
| Which targets and runs cost the most on this machine? | `fastgate analyze --all-projects` |
| Why did this run take so long, or why did it fail? The user gave you a run ID | `fastgate analyze run <ID>` |
| Did a release of fastgate or a change make runs faster? | `fastgate analyze --since 0.7.0 --result passed --full --target <name>`, then the same with `--until` for the time before |
| What happened on another machine? | `fastgate analyze --from <zip>`, with a zip that `fastgate export` wrote there |
| Which test cases are slow? | `fastgate times`, because `analyze` stops at the target |
| Why would this target run again now? | `fastgate why <target>` |

Give `--json` when you compute with the numbers: it holds every number unrounded, and `fastgate schema analyze` and `fastgate schema analyze run` describe it.

## Many runs

```sh
fastgate analyze                        # this project, the last 7 days
fastgate analyze --since 24h --starter claude --result failed
fastgate analyze --since 2026-12-01 --until 2026-12-07 --in-worktree slot-3
fastgate analyze --from export.zip --since 92d --top 30
```

- `--since` and `--until` take a length (`30m`, `24h`, `7d`), a day, or a release of fastgate, which means its first run here. A day given to `--until` counts whole.
- `--project`, `--in-worktree`, `--target`, `--command`, `--result`, `--starter`, `--fastgate`, `--full` and `--filtered` each leave runs out, and they combine. `--full` keeps the runs that chose no cases, `--filtered` the others.

The output of `fastgate analyze --project shop --top 3`:

```text
60 runs from 2026-12-16 15:24 to 2026-12-23 15:24, from this machine's store
projects: shop-4f2a9c01d7be (60)
of these runs, 2 do not say where their time went, 3 lack the core time of a target

core time 2h57m (4 unknown), from command to verdict 53m02s, granted threads used 30%

Where the time went
  stage        time  share
  waited      5m30s    10%
  got ready   2m56s     6%
  built      21m55s    41%
  tested     21m21s    40%
  finished      22s     1%
  unknown       56s     2%

How the runs ended
  result       runs    time
  passed         54  49m03s
  failed          4   3m02s
  interrupted     2     56s

What the runs waited for the longest
  waited                      runs   time
  for threads (threads)         25  3m38s
  for threads (narrow)           5  1m36s
  for memory (floor)             1   9.5s
  for something not recorded    27   5.9s

The targets that ran the longest, 3 of 4. Those of one run work side by side, so their times add up to more than the runs took
  target      kind  ran  reused  failed    time  waited   built  tested  without parts          core time  most memory
  api-tests   test   52       0       3  39m38s  13m09s  10m44s  15m58s              2  1h30m (2 unknown)      8.7 GiB
  web-tests   test   33       0       1  28m36s  10m37s   5m13s  12m53s              1  1h00m (1 unknown)      8.5 GiB
  mail-tests  test   10       1       0  10m15s   6m09s   4m29s   2m38s              0              7m54s      5.6 GiB

The runs that took the longest
  ID            started           result   time  waited  command
  6fc6a981e8d6  2026-12-23 05:17  passed  3m54s     15s  run --no-fail-fast api-tests mail-tests
  5ae14b97e682  2026-12-23 05:26  passed  3m26s    39ms  run api-tests web-tests
  6a5a1f71ccf6  2026-12-23 04:11  passed  2m36s     12s  run --no-fail-fast api-tests web-tests

`fastgate analyze run <ID>` tells everything about one run. --json gives every number here.
```

Read it in this order:

1. The first lines: which runs were read, and how many lack a number.
2. The three numbers. Core time is the processor time of the targets, so it says how much work there was: better reuse and narrower targets lower it. The time from command to verdict is what people waited. "Granted threads used" is how well the work filled the threads: a low share means that something ran alone, such as one long build or one long case.
3. Where the time went. Much `waited` is a full machine (`06_queue-and-status.md`), much `built` is compiling (`15_test-speed.md`), and much `tested` is the tests themselves (`07_flaky-and-slow.md`).
4. The targets at the top, then one run of them with `fastgate analyze run <ID>`.

## One run

`fastgate analyze run 5e3104` prints:

```text
run 5e31044a3327 (internal ID 1797996237293-897765): passed, exit 0, after 1m08s
  fastgate run --no-fail-fast api-tests web-tests worker-tests mail-tests
  project shop-4f2a9c01d7be, worktree /code/shop/slot-17, commit 6ae5fb6b6875
  2026-12-23 08:53 to 2026-12-23 08:55, started by Claude Code, fastgate 0.7.1

Where its time went
  stage       time  share
  waited     905ms     1%
  got ready   1.4s     2%
  built        47s    70%
  tested       17s    26%
  finished   508ms     1%
  it waited for threads: it waits for 6 threads, 2 are free, and it starts on what is free within 9.6s

core time 6m01s, from command to verdict 1m08s, granted threads used 41%
threads: 5.4 used on average of 13 granted; memory: 6.8 GiB at most in one target (api-tests), 17.8 GiB granted

What set its end
  2.2s to 49s: api-tests, waited for a lock 696ms, built 47s, a build that the next one needed too
  49s to 1m07s: web-tests, tested 17s
  api-tests ended 2.0s before the last one, so a faster last target alone saves no more than that

The targets that ran
  target      kind  result  started   time  waited  built  tested  other  core time  threads  most memory  cases
  api-tests   test  passed     2.2s  1m03s   696ms    47s     15s    0ms      4m27s      4.2      6.8 GiB    933
  mail-tests  test  passed      49s  1m03s     47s    0ms    8.9s   6.2s        29s      0.5    229.9 MiB    747
  web-tests   test  passed      49s  1m05s     47s    0ms     17s  315ms      1m04s      1.0    150.8 MiB    671

The passes it reused
  target        from the run                        time there
  worker-tests  no kept run (1a2a0d9ccdc-344536-2)       1m20s

What came next in its worktree
  the same command did not run again

Its report and log are no longer kept.
```

"What set its end" is the way to look for time: only a faster step on that way makes the run end earlier. Here the build of `api-tests` held up the other two, so the 47 s of building matter and the 8.9 s of `mail-tests` do not.

A failed run also lists each cause once, says since when earlier runs met it, and gives the command that runs it again. When its report is still on this machine, the answer says why each target ran again, and it ends with the paths of the report and the log.

## Traps

- "unknown" is not zero. `1h30m (2 unknown)` means at least 1h30m, because two parts were never measured. Never fill in a 0.
- The times of targets add up to more than the runs took, because the targets of one run work side by side. Compare a target with itself, not with the run.
- Red, stopped and narrowed runs count too. Before you compare two periods, keep like with like: `--result passed --full`.
- `--worktree <name>` does not filter. As on every command, it acts as if started in that worktree. `--in-worktree` filters.
- In a folder without a project it reads every project. `--from` does too, because an export gives the projects plain names, such as `project-1`.
- An export's period counts back from its last run, not from today. It hides paths outside the exported checkout, so a run's worktree can be unknown, and it never says why a target ran again. Two causes that differ only in a hidden path look the same in it, so "failed so before" can count more runs than on the machine itself. One made before 0.7.1 holds no run IDs, so name a run by the internal ID the answer shows, and it does not say what caused a failure.
- "Against its usual" compares with the last 20 green runs of the same command, word for word. It is missing below three of them, which is not a sign that all is well.
- Exit 0 means that the runs were read, whatever their results were. Exit 2 means a wrong filter, an ID that no kept run has (FG1033), or a zip that is no export.
- A run that is still going is not in it (`fastgate queue`). Runs are kept for 92 days, their reports and logs for a shorter time.
- The output names projects, paths and commands of this machine. Do not paste it into a public issue; `11_report.md` has the way for that.
