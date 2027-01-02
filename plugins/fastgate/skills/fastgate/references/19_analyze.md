# What runs and Git history show with `fastgate analyze`

Core time excludes containers outside the run's process tree. The note appears only when a recorded service used a container engine that fastgate recognized in its commands or scripts. Older records lack that information. For example, a database started by a separate container daemon may use CPU beyond the total you see here. Build sizes in `fastgate status` and `fastgate doctor` include `target` beside tracked Cargo manifests in nested folders.

`fastgate analyze` adds up the runs fastgate kept, `fastgate analyze run <ID>` tells everything about one of them, `fastgate analyze compare` says whether something got faster, `fastgate analyze trend <check>` since when, and `fastgate analyze reuse` why checks ran again. Three more take one question each over many runs: `fastgate analyze time`, `machine` and `failures`. All of them read records that are already there, so they start no test, change nothing and answer in about a second or less. Use them instead of opening logs one by one.

The tables and live view call a job a check, or a test group when it only runs tests. Keep using `fastgate analyze time --by target` for a row per check and `fastgate analyze --target api.unit` for one check. The JSON keys still use `target` and `targets`.

## When to use it

| Question | Command |
|---|---|
| Where did the time of this project's runs go this week? | `fastgate analyze` |
| Which large files change often, and which change together? | `fastgate analyze code` |
| What is worth doing about it? | the last part of `fastgate analyze` |
| On which day, in which worktree, at which hour, or by which agent did the time go? | `fastgate analyze time --by day`, or `worktree`, `hour`, `starter`, `session`, `project`, `command` |
| What does one run of each check take, and how often does it fail? | `fastgate analyze time --by target` |
| How much did the runs write to disk? | the last column of `fastgate analyze time` |
| How much did caching keep off the SSD? | the line `written` of `fastgate analyze`, or of `fastgate analyze run <ID>` for one run |
| Did the machine hold the runs back? What did they wait for? | `fastgate analyze machine --all-projects` |
| What goes red again and again? Which test is unsteady? | `fastgate analyze failures` |
| Which checks and runs cost the most on this machine? | `fastgate analyze --all-projects` |
| Why did this run take so long, or why did it fail? The user gave you a run ID | `fastgate analyze run <ID>` |
| Did a release of fastgate make runs faster? | `fastgate analyze compare --fastgate 0.6.2 0.7.0` |
| Is this week faster than the week before? | `fastgate analyze compare` |
| Why did this run take longer than that one? | `fastgate analyze compare <ID> <ID>`, the earlier one first |
| Since when is this check slower? | `fastgate analyze trend <check>` |
| Why do tests, lint or type check run again instead of answering from their last pass? | `fastgate analyze reuse` |
| Behind which run did this one wait? | `fastgate analyze run <ID>` |
| What happened on another machine? | `fastgate analyze --from <zip>`, with a zip that `fastgate export` wrote there |
| Which test cases are slow? | `fastgate times`, because `analyze` stops at the check |
| Why would this check run again now? | `fastgate why <check>` |

Use `--json` to compute with the unrounded numbers. `fastgate schema analyze` describes the result. Add `code`, `run`, `compare`, `trend`, `reuse`, `time`, `machine` or `failures` to see that view's schema.

## Where code is hard to change

```sh
fastgate analyze code
fastgate analyze code --since 90d --top 5
fastgate analyze code --since 2026-12-01 --until 2026-12-14 --json
```

Start here when choosing a file to split. Each file ranks by its current lines multiplied by the number of commits that changed it. The two percentages show how much of the code the listed files hold and how many of the changes they received. A commit touching two code files counts once per file. The ranking never fails a check.

- Run the command from any folder in a Git checkout, or choose one with `--dir`. If fastgate finds no project config, it reads the whole checkout, even from a subfolder. The project name is the checkout folder name and all edit waits are unknown. To start recording runs, use `fastgate init` at the checkout root and then `fastgate run`.
- A config sets the project root and links it to its kept runs. A broken config or a missing file named by `FASTGATE_CONFIG` still gives an error. Exports, project selectors and run filters do not apply. Give a length or a local day for each end of the period. A day named by `--until` counts in full. Release numbers do not apply.
- The default is 30 days and 10 rows per list. With fewer than 10 commits, try a longer period. A shallow clone reports how far back it goes. Check the names of unread files before drawing conclusions.
- Sizes are today's tracked files, even with an earlier `--until`. Growth counts lines added less lines removed in commits, excluding merges. Tests in separate files count apart. Blank lines, comments and inline tests count with their file. Generated and vendored files are left out.
- The `last 7 days` column ends at the end of the period. For a shorter period it covers just those days. In JSON, `weeks` starts with the week of the oldest commit read. Weeks run back from the end of the period and appear oldest first. The first can be short. Each gives `start_ms`, `added` and `removed`.
- The text names up to three files whose contents or changes could not be read. See `unread` in JSON for the full list. Growth totals leave out changes Git could not count. A file that can be read today can still rank with unknown growth, shown as `grew: null` and `weeks: []` in JSON.
- `an edit waits` is the median time to a pass or failure after editing only that part of the project, without queue time. A part is the nearest package folder, or the project root. This uses kept commands of this project in the same period. fastgate has recorded changed files since 0.7.3. Commands with a filter, `--no-cache`, missing times or arguments, or an incomplete list of changed files do not count. With fewer than five measurements it says `unknown`.
- For a pair, “21 of 25 times” means the file that changed less often changed 25 times, 21 of them with the other file. The two files belong to different parts. A pair needs at least eight common commits and at least half the changes of the less frequently changed file. Commits touching more than 30 code files do not count toward pairs.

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
of these runs, 2 do not say where their time went, 4 targets lack their core time

core time 2h57m (4 targets unknown), from command to verdict 53m02s, granted threads used 30%
written 96.3 GiB+: 61.2 GiB+ to the SSD, 35.1 GiB to RAM · ~2.6 GiB saved by reuse · ~37.7 GiB kept off the SSD, ~38% cached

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
  api.tests   test   52       0  3 (6%)  39m38s  13m09s  10m44s  15m58s              2  1h30m (2 unknown)      8.7 GiB
  web.tests   test   33       0  1 (3%)  28m36s  10m37s   5m13s  12m53s              1  1h00m (1 unknown)      8.5 GiB
  mail.tests  test   10  1 (9%)       0  10m15s   6m09s   4m29s   2m38s              0              7m54s      5.6 GiB

The runs that took the longest
  ID            started           result   time  waited  command
  6fc6a981e8d6  2026-12-23 05:17  passed  3m54s     15s  run --no-fail-fast api.tests mail.tests
  5ae14b97e682  2026-12-23 05:26  passed  3m26s    39ms  run api.tests web.tests
  6a5a1f71ccf6  2026-12-23 04:11  passed  2m36s     12s  run --no-fail-fast api.tests web.tests

`fastgate analyze run <ID>` tells everything about one run. --json gives every number here.
```

Read it in this order:

1. The first lines: which runs were read, and how many lack a number.
2. The three numbers. Core time is the processor time of the checks, so it says how much work there was: better reuse and narrower checks lower it. The time from command to verdict is what people waited. "Granted threads used" is how well the work filled the threads: a low share means that something ran alone, such as one long build or one long case. A run can get more threads while it goes, or give some back, so each number of threads counts for as long as the run had it, and the wait in line counts for nothing. A run that does not say how its threads changed is left out of this share: a run inside another run, one of a fastgate before 0.8.0, and one with so many changes that not all were kept. The first lines say how many those are.
3. What was written. `cached` is the part that did not go to the SSD: the bytes to RAM and those that reused checks would have written, held against all of it. Below are the signs.
4. Where the time went. Much `waited` is a full machine (`06_queue-and-status.md`), much `built` is compiling (`15_test-speed.md`), and much `tested` is the tests themselves (`07_flaky-and-slow.md`).
5. The checks at the top, then one run of them with `fastgate analyze run <ID>`.
6. What is worth doing, the last part.

In the line `written`, `~` marks an estimate: a reused check saves the middle of what its last ten passes wrote. `+` means at least so much, because some checks have no number. Runs of a fastgate that did not count a number yet read `unknown`, never 0. Lint and type checks that a run reused have no number for what they saved. Copies that fastgate later saves from RAM to the SSD are in no check's bytes. `--json` has it under `written`, with how many checks each number lacks in `unknown`.

## What is worth doing

`fastgate analyze` ends with at most five findings, the most hours first:

```text
What is worth doing, the most hours first
  1. api.tests set the end of 60 of 74 runs: 2h23m in which nothing else still ran
     evidence: it was the only target of 20 of these runs. In all of them it took 33m25s to build and 2h13m to test
     at most: so much earlier the runs had ended without api.tests. A faster or a split one wins a part of it
     more: fastgate analyze --target api.tests --since 7d
  2. 10 commands ran again after the same command was green at the same commit, with no newer uncommitted file, which took 28m03s
     evidence: all of them ran whole targets
     likely: The records do not say whether a file was reverted or deleted in between, or whether an ignored file or the environment changed. A command with --no-cache does not count
     counted twice: up to 27m43s of it can be in the findings above too
     more: fastgate analyze run 6fc6a981e8d6
```

Start with the first one and run its last line. The hours are time from a command to its verdict, added up over the runs. Do not add up two findings when the later one says "counted twice". The word before the reason says how sure the hours are: `measured` went there, `at most` is the limit of what a change wins, and `likely` is worked out from records that do not say it themselves.

| Finding | What its hours are | What to do |
|---|---|---|
| a check set the end of most runs | the time in which nothing else still ran | make it faster or split it (`15_test-speed.md`) |
| runs waited for threads, or for memory | their waits in line | put checks that you start as several commands into one `fastgate run`. Otherwise change nothing, because the queue divides the machine (`06_queue-and-status.md`) |
| a test reused no pass | in the runs that asked the same again at the same commit, the time in which nothing else still ran | read the reasons its runs gave, then `fastgate analyze reuse --target <target>` |
| no pass of a test could count, for one reason in each of 5 whole runs or more | the time the test ran alone at the end, without its waits | what the finding says. `fastgate improve` shows it as FG6927 |
| one cause was red in 5 runs or more | the runs after the first one | fix the cause, or run only that case until it is green |
| a check was red and green for the same command at the same commit | in its red runs, the time in which nothing else still ran | check first that no file was reverted or deleted in between, then make the case it names steady (`07_flaky-and-slow.md`) |
| a check takes longer for each case since a day | in each run since, how much longer its cases took, as far as nothing else still ran. A wait for others is not in it | look at what changed on that day |
| green commands ran again at the same commit, with no newer uncommitted file | those runs | do not repeat a green command |

- A check with both red and green runs appears in `fastgate improve` even below one percent of the time or with no recorded time alone. FG6926, FG6927 and a run on few threads appear there below one percent too. Other findings below one percent are left out. With several projects, those in folders for temporary files are left out too, and the last line gives their time.
- A finding says only what the records show. A run in which a check does not say when it ran counts for no check, and a time that some runs do not know names how many.
- `fastgate improve` groups suggestions under the finding they answer. Each entry shows the most time one change could save. For one long test it counts at most what splitting that test could save. The same holds for test setup. A time limit counts only the runs that ran into it. The time reads `unknown` when the kept runs cannot measure a saving, as for a check whose time varies widely.

A failing run can say `api.unit: login passed before on the same recorded inputs` (`previous_pass` in JSON). It checks recent commands in the project, looking back up to 100. The work and its supporting input records must match, and the earlier execution must have passed that case on its first try. A skipped or reused case cannot supply that evidence. The failure still counts.

### A run on few threads

When a long check gets few threads, look for `few_threads` in `fastgate improve --json`. In `fastgate improve` the entry names one run so you can inspect it.

```text
   1m10s  the queue counted only 6 threads for run 6fc6a981e8d6 from 15s
          Each extra thread came with 4.0 GiB more memory for checks. At 15s, other runs held 18 threads and all other work used 4.6 cores. Check whether more jobs were ready.
          see more: fastgate analyze run 6fc6a981e8d6
```

The time covers a small grant that lasted at least a minute. The queue can say that its memory estimate held ready work back when it checked for spare cores and memory throughout that time. Otherwise it can show the extra memory that came with more threads. In that case the CPU numbers are a reading at one end of the interval. They cannot prove that cores stayed idle or that the tool could use more. Read the named run to see which check ran then. A run that only gave threads back and took them again gets no finding. A single test may have needed just one thread.

## What the tests themselves cost

`fastgate improve` and the Improve page also read seven days of whole runs for eight causes that spoil reuse, build again or write to the disk. Each shows only when it was measured and came back. Each has an ID and a status like the other entries, and goes away by itself once the runs stop showing it. `../optimizations/12_tests-that-keep-their-pass.md` has the repairs, `../optimizations/02_recipes-that-copy-everything.md` the one for FG6926, and `../optimizations/08_rust-builds.md` those for FG6924 and FG6930. FG6927 to FG6929 are answered in the config, and each says how.

| Code | JSON | It says | It stays silent when |
|---|---|---|---|
| FG6923 | `writes[]` | at least 3 whole runs of a group wrote 1 GB or more together, green and red ones apart | a run had a filter, or its writes were not measured or came from another kind of counter |
| FG6924 | `rebuilds[]` | at least 5 different edits of one Rust package made Cargo build it and packages that use it again, and each edit wrote 1 GB or more on average. `users` says how many packages use it, `average_bytes` and `average_ms` what one edit costs | fewer than 2 packages use it, other files changed in the same build, or the computer doesn't count what a build writes, as on a Mac |
| FG6925 | `misses[]` | a green check missed its pass at least twice, and only the variables, the tools, the toolchain or the settings differed. Checks with the same cause make one entry | a file changed too, or nobody recorded the reason. The text also leaves out a cause below 30 seconds of check time, and JSON keeps it |
| FG6926 | `changes[]` with this `code` | at least 2 commands ran tests again only because a recipe changed files that none of these tests opened. It proposes the `reads` line, when the records allow one | anything else changed too, or the watch on opened files had a gap. Only Linux has that watch |
| FG6927 | `changes[]` with this `code` | each of at least 5 whole runs of a test refused a pass for the same reason, such as `docker` in its script or a missing `reads` | a run reused a pass, gave another reason or none, or the config says `reuse: false` |
| FG6928 | `ram[]` | `ram.budget` is set, and a project's Rust builds skipped the RAM cache in at least 5 runs that wrote 1 GB or more. It names the setting in the way, such as a `target-dir` outside the checkout | one build did use it, the runs don't say why, or the budget is `0GiB` |
| FG6929 | `ram[]` | no `ram.budget` is set, and Rust builds that it would serve wrote 10 GB or more in at least 5 runs. It says what to write and about how much that may save | the computer has less than 32 GB of memory, the budget is `0GiB`, or the project's own settings keep its builds out of RAM |
| FG6930 | `rebuilds[]` | in at least 3 runs Cargo built a package again though no file of the project had changed, because its build script or a macro watches Git. `watches` names the files, such as `logs/HEAD`. The builds took a minute or wrote 1 GB together | the build script has no `rerun-if-changed` line, because Cargo then watches the package's own files and none of Git, or something else changed too |

```text
  18.6 GiB  FG6924  render: 8 edits built it and up to 41 other packages again
            Move what changes often into a package that few others use. Each edit wrote 2.3 GiB and took 21s on average.
   6.2 GiB  FG6930  version: 7 runs built it and up to 12 other packages again, and no file had changed
            It watches Git's `logs/HEAD`. Give test builds a fixed value, the same in every build that shares the folder, or keep the stamp in a small package that only the final program uses.
       48s  FG6925  PATH changed: 1 check missed its pass 2 times
            At most 48s of check time across web.unit. Check which shell or task launcher sets it each run.
```

The first column is a time or a size, and at most what one change wins. For FG6924 and FG6930 it is what the builds wrote. `message` in `--json` holds the evidence and the limits of each.

- **Bytes are no minutes.** FG6923 names no time, because fewer writes need not end a run sooner. The time in `rebuilds[]` is the time of the builds, without the tests.
- `potential_bytes` in `writes[]` is a comparison: green runs with the lightest green one, red runs with the median of the green ones (`pass_median_bytes`). It holds only when the runs did the same work. `0` means that there is nothing lighter to compare with, and not that nothing can be saved.
- A write counter includes what the build wrote, and it names no file. In `rebuilds[]`, `written_bytes` is what the builds alone wrote, and `programs` has the sizes of the test programs.
- After you took over a `reads` line of FG6926, change a file that the tests need and see them run.
- `misses[]` has one row for each check. Rows with the same `project`, `input` and `first_name` share one cause, and `group_checks`, `group_misses` and `group_check_ms` hold the sums of that cause, so never add them up over the rows.
- For FG6925, find which shell, task launcher or version manager changes the input. When one folder comes and goes and only `PATH` changed, `fastgate improve` can name that folder, how many checks ran again and the time they took. That time includes checks that may have overlapped. If none of the project's tools, recipes or services need that folder, set `checks.path.remove` as in `02_config.md`. Older runs only recorded the variable name.
- FG6927 goes away after `reuse: false`, which says that the check must run every time. Write it only when that is true.
- Only the owner of the computer sets `ram.budget`, so show FG6928 and FG6929 to the user before you change it. The saving in FG6929 is an estimate (`06_queue-and-status.md` § RAM cache on Linux).
- FG6924 and FG6930 need some days of runs after an update, because older records do not say why Cargo built. Each build counts for one of the two at most. A package in `also` watches Git in the same builds, so change all of them, and do not add their rows up.

## Rust features in a shared build

A check can pass because a second package turns on a feature of a dependency they share. Run `fastgate why api.unit` to see which other checks supplied packages to the build that made the pass. Older passes may have no names. The names alone say nothing about which features changed.

`fastgate improve` compares the shared and separate Cargo feature trees offline for packages with a check of their own. It lists up to three in one finding. A missing lock file, an unavailable dependency or a failed lookup can leave no finding. No test runs during this comparison.

For example, if the check for package `api` may depend on the `json` feature of `wire`, try `cargo test -p api` from the Cargo workspace. Even `fastgate run api.unit --no-cache` can use the shared build. If the separate test fails because it really requires JSON support, add the suggested line under `[dev-dependencies]` in `api/Cargo.toml`, keeping the project's source and version. For a local `wire` package that might be

```toml
wire = { path = "../wire", features = ["json"] }
```

Try the separate test again. If the test should work without the feature, fix the assumption in the test or the package instead. Check that the separate failure really needs the feature before changing a manifest.

## Ignore a warning

`fastgate improve` is one list. An entry is a suggestion or a warning. A suggestion shows only there. A warning also stands after every run, just above the verdict, until its cause is gone:

```text
warning FG2046  3f0c9a1e  code lies outside every boundary: 3 files
  code lies outside every boundary: `scripts/seed.py`, `scripts/load.py`, `tools/dump.py`. Add missing paths to a boundary
  next: fastgate config show
to ignore a warning, ask the user first, then run: fastgate improve set <ID> ignored --reason "…"
```

A warning never makes a run red. So tell the user about each open one in your report: what it is, what it costs, and what you suggest. Repair it when the repair belongs to your task. Never ignore one on your own, because the next agent and the whole team stop seeing it.

- **The ID** comes from the code and what the warning is about, such as a package, a check, a file or a setting. So the same warning has the same ID on every computer, in every worktree and after every release. The cost and the date are no part of it.
- **Ignore one:** `fastgate improve set 3f0c9a1e ignored --reason "one-off scripts"`. The reason is required. Write why the warning does not matter here, so that somebody can judge it in a year.
- **Ignore a kind:** `fastgate improve set FG2046 ignored --reason "…"` holds for every warning with that code in this project, also for later ones.
- **Show it again:** `fastgate improve set 3f0c9a1e not-started`, or the same with the code.
- **See what is ignored:** `fastgate improve --all` lists each with who, when and why. `--json` always has them.
- **It comes back by itself** when it costs twice as much as on the day it was ignored: `ignored at 2.0 GiB, now 4.3 GiB`. Tell the user the new number. To keep it ignored, set it again.
- **After a repair** a warning that a check gave goes when that check runs again. One that is worked out from the recorded runs, such as FG6924 or FG6930, goes within an hour of work, when those runs no longer show it. `fastgate improve` looks at once.
- **Some can't be ignored,** because they say that a result or a pass may be wrong, such as FG2058 and FG6037. `set` refuses them and says why. An error can't be ignored either.

The ignored entries stand in `.fastgate/ignored.yaml`, with the reason, the name that Git knows, the day and the cost. Commit the file with the change, so it holds for everybody. It is no input of any check: a new line in it starts no test and no build. What is about this computer only, such as its RAM cache limit (FG6928, FG6929), is kept in fastgate's home and holds for no one else.

## The same in the live view

The live view (`fastgate tui`) shows a person these answers, made by the same code as the commands, so its numbers are the ones you read:

| Page and tab | Command |
|---|---|
| Analytics, Summary | `fastgate analyze` |
| Analytics, Compare | `fastgate analyze compare`. `w` holds the runs against the days before or against another version of fastgate |
| Analytics, Waits | `fastgate analyze machine` |
| Analytics, Reuse | `fastgate analyze reuse` |
| Analytics, Failures | `fastgate analyze failures` |
| Improve | `fastgate improve`, always for the last 7 days, and the build folders that no run used for a week. Warnings stand first. `x` changes the status and asks for a reason before it ignores one, and `W` shows all, the warnings or what is ignored |
| Code quality, Hard places and Together | `fastgate analyze code --since 30d --json` for one project's folder. Press `v` to switch tabs and Enter to open a file or pair |

Analytics and Improve start with a list of projects over the last 7 days. Enter opens one. The first row of Analytics, `All projects`, opens the answers for all of them. There `t` changes the days and `e` reads a zip that `fastgate export` wrote, with `p` for one project of it.

Code quality starts at 30 days. Choose one project on this machine. The page reads its checkout and Git history, so an export or a sum over projects cannot answer. Press `t` to change the days and `r` to read again after an edit. On each page, `c` copies the command with the same choices. Keep any `--dir` in that command so you read the same checkout. When a person tells you a number from there, run that command.

## The time by one thing

`fastgate analyze time` takes the same filters and splits the time into rows by day, or by what `--by` names: `project`, `target`, `command`, `worktree`, `starter`, `session`, `day` or `hour`. `fastgate analyze time --project shop` ends with:

```text
Where the time went by day, all 3. It is the time from command to verdict, and runs side by side each count
  day         runs  failed    time  share  waited  built  tested   rest  unknown          core time  granted threads used                    written
  2026-12-21    20       1  17m30s    33%   1m20s  7m25s   7m41s  1m04s                      58m10s                   29%                   41.2 GiB
  2026-12-22    25       2  22m12s    42%   3m00s  9m10s   8m10s    56s      56s  1h14m (4 unknown)                   30%       52.8 GiB (3 unknown)
  2026-12-23    15       1  13m20s    25%   1m10s  5m20s   5m30s  1m20s                      44m30s                   31%  unknown (4 of 19 recorded)
  rest: getting ready and finishing. unknown: the time of runs that do not say where it went
```

- `waited`, `built`, `tested`, `rest` and `unknown` add up to `time`. `hour` is the hour of the day of all days together, so it shows when the machine is full.
- With less than half of its parts recorded, a sum reads `unknown (4 of 19 recorded)`. Do not work with the part that is known; `--json` holds it with both counts.
- To see what a build wrote, use `fastgate analyze time --by target` or `fastgate status --machine --disk --json`. A worker's total includes its tests. A shared build counts once under the check that ran it. A split check needs compatible counts from all parts that ran.
- In `fastgate run --json`, check `write_source` on the target. On Linux, `proc/self/io` counts the worker and the children it waited for, less writes they canceled during that target. A cancellation can cover pages dirtied earlier. A negative balance stays unknown. Other counters report cgroup traffic (`io.stat`) or child charges (`getrusage`). Device totals also include filesystem overhead and unrelated activity. When `write_bytes` is null, read `write_reason` and keep it unknown.
- `session` shows the first 8 characters of an agent's session, and `--json` has all of it.
- By `target` the time is the check's own, from its start to its end. A second table, "What one run takes", gives the middle run and the usual spread of the runs of all its cases that were green, as `trend` does for one check. `failed` counts red runs of chosen cases too, so a high share there is often an agent at work on one test.

## Did the machine hold the runs back

`fastgate analyze machine --all-projects` shows what the runs waited for in line, the longest waits, how many runs were at work at once, and how much of their memory their checks held. A part of its output:

```text
waited in line 24m10s, 9% of the time from command to verdict

What the runs waited for in line. The time is that of all of them together
  waited                 runs    time  one run  usual spread  longest
  for threads (threads)    61  19m40s     2.1s  260ms to 48s    3m12s
  for memory (floor)        9   4m30s      21s  4.0s to 1m02s   1m20s

How many of the runs were at work at once. The time is that of the clock, from the first target that started to the last one that ended
  at once   time  share  threads granted
  none     5h10m    69%
  1        1h40m    22%             15.8
  2       38m00s     9%             25.1

The memory that one run was granted, and what its targets held of it, 1 of 9
  runs of    runs  share   granted         usual spread  held at most          usual spread  of the granted  usual spread
  api.tests   104    46%  16.0 GiB  8.0 GiB to 16.0 GiB       1.9 GiB  780.2 MiB to 3.1 GiB             12%     5% to 24%
  Nine in ten runs of api.tests held no more than 24% of the memory they were granted, so fastgate could charge such a run less, unless its containers and services need the rest, which no run records
```

- Waits of a share below a tenth are no reason to change anything. When threads hold the runs back, put checks that you start as several commands into one `fastgate run`, and look at `fastgate analyze time --by hour` for when. Don't hold runs back by hand, because the queue divides the machine (`06_queue-and-status.md`).
- `none` for most of the time, with long waits elsewhere, means that the runs came in bursts, not that the machine is too small.
- Only the runs that the filters keep count. Without `--all-projects`, the other projects' runs are missing from "at once".
- "Threads granted" adds up the threads that those runs had at each moment. A run that does not say how its threads changed is missing from "at once".
- "Held at most" adds up the most of each check, so it is never too low for the checks. Containers and services are not in it. fastgate sets the grant by itself, from what earlier runs used and from what is free, so change no setting for the sentence at the end. Tell the user about it when runs also waited for memory.

## What goes red

`fastgate analyze failures` lists each cause once, those that took the most time and those that the most runs met, and then the checks that were red and green in one state. A part of its output:

```text
31 runs failed and 2 could not run or be judged, which took 41m20s after their wait in line

The causes that took the most time or that the most runs met, 2 of 14. A run with several counts whole for each, so their times add up to more than the runs took
  target      runs    time  cases  worktrees  first             last              last ID       cause
  api.tests      8  12m05s      3          2  2026-12-21 09:14  2026-12-23 11:05  6fc6a981e8d6  the test process reached its time cap
  mail.tests     6   4m40s      1          1  2026-12-22 16:20  2026-12-22 17:02  5ae14b97e682  no server answers on port 2525
  11 of the 14 causes were met by one run alone

Red and green in one state, 1 of 1. The time is the target's own, from its start to its end
  target     kind  states  red  green  time of the red  last red ID   cases  the case that was red most often
  api.tests  test       2    3      4            2m10s  6fc6a981e8d6      1  shop-api tests::login::a_slow_server_is_asked_again (3)
```

1. Take the first cause, and read all of it with `fastgate analyze run <last ID>`.
2. A cause in several worktrees over several days is not one agent's change. Fix it on the main branch.
3. A check that was red and green in one state is likely unsteady. Clean worktrees at the same commit can match. A worktree with local edits compares only with itself. The failed case below the title in `fastgate improve` may have run on only one side of the comparison. Check first that no file was reverted or deleted in between, because the records do not say so. Then make the named case steady (`07_flaky-and-slow.md`).

## One run

`fastgate analyze run 5e3104` prints:

```text
run 5e31044a3327 (internal ID 1797996237293-897765): passed, exit 0, after 1m08s
  fastgate run --no-fail-fast api.tests web.tests worker.tests mail.tests
  project shop-4f2a9c01d7be, worktree /code/shop/slot-17, commit 6ae5fb6b6875
  no uncommitted file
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
written 7.9 GiB: 1.8 GiB to the SSD, 6.1 GiB to RAM · 0 B saved by reuse · 6.1 GiB kept off the SSD, 77% cached
threads: 5.4 used on average of 13 granted; memory: 6.8 GiB at most in one target (api.tests), 17.8 GiB granted

What set its end
  2.2s to 49s: api.tests, waited for a lock 696ms, built 47s, a build that the next one needed too
  49s to 1m07s: web.tests, tested 17s
  api.tests ended 2.0s before the last one, so a faster last target alone saves no more than that

The targets that ran
  target      kind  result  started   time  waited  built  tested  other  core time  threads  most memory  cases
  api.tests   test  passed     2.2s  1m03s   696ms    47s     15s    0ms      4m27s      4.2      6.8 GiB    933
  mail.tests  test  passed      49s  1m03s     47s    0ms    8.9s   6.2s        29s      0.5    229.9 MiB    747
  web.tests   test  passed      49s  1m05s     47s    0ms     17s  315ms      1m04s      1.0    150.8 MiB    671

The passes it reused
  target        from the run                        time there
  worker.tests  no kept run (1a2a0d9ccdc-344536-2)       1m20s

What came next in its worktree
  the same command did not run again

Its report and log are no longer kept.
```

`waited` is what the check waited for others: the lock of another command's build and, inside the run, a shared build, a test slot or memory.

`threads: 5.4 used on average of 13 granted` holds the busy threads against those that the run was allowed on average, such as 9.3 for one that grew from 4 to 12. `of 4 granted at its start` means that nobody knows how its threads changed later, so it has no share.

"What set its end" is the way to look for time: only a faster step on that way makes the run end earlier. Here the build of `api.tests` held up the other two, so the 47 s of building matter and the 8.9 s of `mail.tests` do not.

A run that waited in line for a second or longer lists the runs that had been granted threads meanwhile, of any project, at most three, the most threads for the longest first. That comes from the start and the end of the kept runs, so a run that is still going, or that an export leaves out, is missing. `no uncommitted file` means a clean checkout, and `uncommitted files: unknown` that nobody knows. A run on a clean checkout lists its lint, type and own checks too, with the time each ran, or for a reused one the time of its pass.

A failed run also lists each cause once, says since when earlier runs met it, and gives the command that runs it again. The answer also says why each check ran again: in the words of the report while that is still on this machine, and later in the short words of "Why checks ran again". It ends with the paths of the report and the log.

## Did it get faster

```sh
fastgate analyze compare                                  # the last 7 days against the 7 before them
fastgate analyze compare --since 2026-12-20 --before 10d  # from that day on, against the 10 days before it
fastgate analyze compare --fastgate 0.6.2 0.7.0           # two versions, over all kept runs
fastgate analyze compare 4f2a9c01d7be 5b3c8e1d0a42        # two runs, the earlier one first
fastgate analyze trend api.tests                          # per day and per version, the last 30 days
```

A part of the output of `fastgate analyze compare --fastgate 0.6.2 0.7.0`:

```text
Targets that ran whole and green on both sides: 2
  time          2 less, 0 more, 0 no clear difference; 2 of the clear ones can be a wait
  core time     1 less, 0 more, 1 no clear difference
  threads used  0 less, 1 more, 1 no clear difference; 1 of the clear ones can be a wait
  over the runs after, the clear changes come to 3m43s less time and 9m56s less core time

  2 of 2, the largest clear change first
                          number        runs  before    usual spread  runs  after    usual spread  difference
  api.tests               time            12   1m02s    59s to 1m06s     9    46s      45s to 49s  25% less, can be a wait
    in fastgate run       core time       12   4m24s  4m06s to 4m37s     9  3m18s  3m05s to 3m27s  25% less
    cases: 933, then 941  threads used    12     4.1      4.1 to 4.3     9    4.2      4.1 to 4.3  no clear difference
  web.tests               time             8     39s      37s to 43s     7    27s      25s to 28s  30% less, can be a wait
    in fastgate run       core time        8   1m04s  1m00s to 1m07s     7  1m07s  1m01s to 1m10s  no clear difference
    cases: 671            threads used     8     1.6      1.6 to 1.6     7    2.4      2.4 to 2.5  50% more, can be a wait

  Without a partner on the other side, 1 of 1
                               runs before  runs after
  mail.tests  in fastgate run            0           3
  not compared of 19 after: 3 without a partner
```

The time is the core time divided by the threads used, so the two rows below it say why it changed. Here `api.tests` got faster because there was less work, and `web.tests` because the same work was spread over more threads.

- **The rule.** A difference is clear when each side has at least 5 runs and the middle run of each side lies outside the usual spread of the other. The usual spread goes from the lowest run to the highest, without the lowest and the highest tenth. Report "no clear difference" as that, and never as "a bit faster".
- **Like against like.** The table of checks compares a check with itself, when it ran whole and green under the same command; runs of the old `gate` count apart. The table of commands compares green commands with the same words that ran and reused the same checks. Everything left out is counted with its reason.
- **Two runs** have no spread. They differ clearly when they are further apart than the usual spread of the last 20 runs like them is wide. When the two are not alike, the answer says why, and the checks that ran whole in both are still compared.
- **Waits.** A check's time is without what it waited for others of its run, such as a shared build, a test slot or memory. `can be a wait` beside a difference means that it is not proven: some runs of the slower side do not say what they waited. Do not call the check slower or faster then. Look at its core time, which no wait changes.
- **`trend`** shows the middle wait of each day beside the time. It gives the time, the core time and the threads used each their own days of change, and names the versions of fastgate whose first run was on that day. Slow days in the middle need at least 10 runs to be named, and the table of days shows shorter ones.

## Why checks ran again

`fastgate analyze reuse` takes the same filters as `fastgate analyze`. When a recipe made groups run again although they opened none of the files that changed, it shows one entry for that recipe: the groups, the time lost, and a `reads:` line to try, or the advice to copy less. A part of what `--top 4` prints:

```text
An earlier pass answered 473 times for a test group or another check, which took 8h43m there. 13175 times one ran: 152h14m, core time 517h45m (415 unknown).
140 runs do not say what became of the lint and type checks, as every one of a fastgate before 0.7.1, so those are in no number here.

Why they ran
  why                                        times    time  share              core time  names it gave
  the command chose some of the cases        10344  62h55m    41%  215h13m (104 unknown)
  no pass was there, and no change is named    862  25h35m    17%    82h54m (80 unknown)
  changed: files                               614  20h53m    14%    69h48m (60 unknown)  gen/schema.rs (69)
  no pass could count                          442  13h38m     9%    50h44m (58 unknown)  a rule (442)
  and 6 more reasons

The runs that chose some of the cases
  9704 runs took 57h16m (43 unknown) after the wait in line. Since fastgate 0.7.1 an earlier pass can answer for such a run, of the whole target or of the same choice
  91 of them came after the same command was green at the same commit, with no newer uncommitted file: 18m34s
  2063 of them do not say in what state they ran, so whether they repeated a green one is unknown
```

| Reason | What it means | What to do |
|---|---|---|
| the command chose some of the cases | `--case` or `--filter`, while `reuse: false` stands in the config | take that line out |
| the command asked for new runs | `--no-cache` | leave it out |
| changed: files | a file that the check counts was different | nothing, when the check tests that file. Else narrow what it counts (`fastgate why <check>` names it) |
| changed: tools, toolchain, configuration, environment | something beside the code was different. Several names mean that all of them were | look for what changes it between runs, such as a variable that each session sets anew |
| the first run in this checkout | no earlier run of it is on record there. Names after it are what differs from another worktree | nothing, when they are what the branch changes |
| no pass was there, and no change is named | often the run before was red, so it left no pass | fix the red one first |
| no pass could count | a rule or a setting let no pass count. The names beside it are the sentences that say which | do what the sentence says |
| unknown | nobody recorded it | |

- The reason names the parts that changed and the first variable or ignored file, and never a changed file that Git tracks. For a run whose report is still there, `fastgate analyze run <ID>` has the whole sentence.
- A group of tests counts, and so does each lint, type or own check, such as one linter in one folder. `kind` in the list of checks tells them apart. `fastgate check` on its own keeps no run, as the old `lint` and `typecheck` kept none, so they are not in it. With `--target` only that group of tests counts.
- Two runs are in the same state when the command, the commit, the version of fastgate, the number of uncommitted files and the time the newest was saved are the same. With local edits the worktree must match too. That holds for a checkout without an uncommitted file too. An older run in such a checkout does not say its state.

## Traps

- A period or a version differs in more than fastgate: the project's own code and tests changed too. Look at `cases` first, because more cases are more work. Only the same commit on the same machine proves that fastgate itself got faster.
- When the machine was busier in one period, the time and the threads used say little. Trust the core time then.
- There is no `analyze targets`, `waits`, `who`, `disk` or `cases`. Each of these words names the command that shows it.
- "unknown" is not zero. `1h30m (2 unknown)` means at least 1h30m, because two parts were never measured. Never fill in a 0.
- The times of checks add up to more than the runs took, because the checks of one run work side by side. Compare a check with itself, not with the run.
- Red, stopped and narrowed runs count in `fastgate analyze`. Do not compare two of its answers by hand; `fastgate analyze compare` leaves such runs out.
- `--worktree <name>` does not filter. As on every command, it acts as if started in that worktree. `--in-worktree` filters.
- In a folder without a project it reads every project. `--from` does too, because an export gives the projects plain names, such as `project-1`.
- An export's period counts back from its last run, not from today. It hides paths outside the exported checkout, so a run's worktree can be unknown. Two causes that differ only in a hidden path look the same in it, so "failed so before" can count more runs than on the machine itself.
- "Against its usual" compares with the last 20 green runs of the same command, word for word. It is missing below three of them, which is not a sign that all is well.
- Exit 0 means that the runs were read, whatever their results were. Exit 2 means a wrong filter, an ID that no kept run has (FG1033), or a zip that is no export.
- A run that is still going is not in it (`fastgate queue`). Runs are kept for 90 days, or `retention.history-days`, their reports and logs for a shorter time.
- The output names projects, paths and commands of this machine. Do not paste it into a public issue; `11_report.md` has the way for that.
