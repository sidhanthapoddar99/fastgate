# The queue, and what `fastgate status` shows

A fastgate run takes a share of threads and memory, called a lease, before it builds or tests. While the machine is full, the run waits its turn. There is one queue for each user account, so your run may wait behind another agent's run in another repository. `fastgate queue` and `fastgate status --machine` work from any folder.

## Why a run waits

A waiting run prints a line such as `run <id> waiting (place 1): it needs 1 thread and 0 are free`. This is normal, and the run starts by itself. Do not kill it and start it again, because a new run goes to the back of the queue.

If you edit a file while `fastgate run --delta main` waits, fastgate chooses checks again before starting. It also picks up changes to the project’s test settings. Leave the run in the queue. If its grant covers the new work, it starts with that grant. If the checks need more memory or different resources, it asks again and may wait again. Undoing the last edit gives the same result as starting the command with no changes.

After at least five seconds of measured waiting, the result of `fastgate run` and its `run.log` include a line such as `waited 1m35s for memory`. This includes waiting for a shared build folder. If the reason changed, the line names the last reason recorded. For a memory wait, check the other runs' current grants in `fastgate status --machine`. A run can grow beyond its starting grant.

| Command | Shows |
|---|---|
| `fastgate queue` | what runs and what waits, in every project, and who started each: an agent, you, CI or a script. A run of an older fastgate than this one has its version beside it |
| `fastgate queue why <run>` | what a waiting run waits for, and behind which runs |
| `fastgate status --machine` | the queue, the load on CPU, memory and disks, recent runs, and what fastgate can use on this machine |

- A command whose stored passes answer everything never joins the queue, so it ends at once on a full machine.
- What other programs keep busy comes off the threads that runs can get. The line then says so: `other programs use 30 of 32 cores, fastgate's runs 2`. A build that was started without fastgate counts as another program. Start it through fastgate, or wait for it.
- A large suite offered only a few threads can wait up to 10 seconds for a better offer. Some tools keep their starting width for the entire call.
- For example, `fastgate run api --filter TestLabels` might get one thread while another run is about to finish. If earlier timings show that starting now would take at least 10 seconds and waiting for more threads would finish sooner, the queue can wait for that release within the first 10 seconds in line. A new filter has no such timing. A short limit can also rule out this wait. Leave the command in line.
- A run that holds its share can still wait before a command, while the machine is short of memory: `<check> waits for room to start a command: <what is lacking>`. This counts against no time limit of a test. Do not stop such a run.
- The wait in the queue counts against `limit`. A run that is still waiting then ends with FG8011 and exit 3, because nothing started. This includes a deadline that interrupts a read of the machine’s limits. For FG8001, check the file named in the message.
- fastgate starts nothing new while a disk has less free space than `reserve.disk-floor`. A new run does not wait for space. Cleanups go on, also `fastgate resources gc`. The run stops at once with exit 3 and FG8041, which names each disk, what takes the most there, and `fastgate cache prune --apply` when that frees something. In a run that already works, FG8036 and FG8037 name the disk. Open Disk or use `fastgate status --machine --disk --json` to see project storage and, when space is low, a read-only preview such as `fastgate cache prune --project shop` (`projects remove` includes history and is suggested only for missing or long-unused checkouts).
- On Linux, a temporary folder with no free space or inodes stops the run with exit 3. Check the named folder with `df -h /tmp` and `df -i /tmp`, replacing `/tmp` with that path. `FASTGATE_TMPFS_DIR` can select a private or sticky tmpfs for the queue’s `TMPDIR`. Runner scratch prefers the account’s private runtime folder in RAM.
- Linux keeps `TMPDIR` in RAM and removes it after the run. Its limit starts at a quarter of the runner's grant and rises to half where that leaves at least 2 GiB for tools. For example, a `custom` running `go test -bench .` with a 4 GiB grant can stage 2 GiB there without setting `GOTMPDIR`. The files still count against the grant. After counting temporary files fastgate waits at least four times as long as that count took before the next regular count, so a fast writer can overshoot the temporary limit between counts. A Go test group already links on disk.
- Once a run has waited for 10 minutes, no newer run may pass it (`reserve.starve-after`).
- `<check>: <test> has run 2m03s, usually within 400ms` means that the run waits for that test and not for the machine. Read `07_flaky-and-slow.md` § A test that hangs.

### Who holds memory

Run `fastgate queue why 1a2d3c41fa6-129781-0` with the waiting run’s ID, or select it on Now. Here the tests can start because the services already have their 4 GiB.

```text
run 1a2d3c41fa6-129781-0 can start at its next check

  Needs at least   7.8 GiB   3.8 GiB for its tests, 4.0 GiB for its services
  Would like      10.4 GiB   6.4 GiB for its tests, 4.0 GiB for its services
  Free now        11.2 GiB   1.5 GiB of it always stays free
  Can use itself   4.0 GiB   its services hold this already
  Why not less               fastgate needs at least 75% of the request

  WHO HOLDS MEMORY  PROMISED    IN USE   NOT YET USED  HOW LONG
  service db         2.5 GiB   512 MiB        2.0 GiB  stays on, usable here
  service mail       768 MiB   150 MiB        618 MiB  stays on, usable here
  service files      768 MiB   126 MiB        642 MiB  stays on, usable here
  other programs               2.7 GiB                 fastgate can't see which
  together                                    3.2 GiB
```

The last amount adds up what the services could still use. When fastgate’s own budget is full, the table shows each promise in full instead.

## Threads and memory

`fastgate queue` answers how many threads a run has, and why not more, for each run and for all runs together:

```text
    threads: 28 maximum, 16 allowed now, 11.4 busy, 71% used, held back by memory
    memory: 48.0 GiB maximum, 24.0 GiB allowed now, 11.2 GiB in use
```

| Words | In `--json`, under `thread_use` | Meaning |
|---|---|---|
| maximum | `maximum` | the most threads the run may ever get |
| allowed now | `allowed_now` | the threads it may use at this moment. The number changes while the run goes on |
| busy | `busy` | the threads that work at this moment. null when nobody could measure them |
| used | `used` | busy divided by allowed over the whole run so far: 0.71 is 71%. null when a part is not known |
| held back by | `held_back_by` | why it has no more now: `memory`, `other-runs` or `own-tests` (its tests have no use for more). Absent when nobody knows why |

`memory_use` has `maximum`, `allowed_now` and `in_use` in bytes. `queue.thread_use` and `queue.memory_use` are all runs together. For all runs, `maximum` is the machine budget. `allowed_now` adds the individual limits. For example, two runs with limits of 32 and 15 on a 32-thread machine can share idle threads. Their limits add to 47. Read `busy` for actual CPU use. After a pause, `queue.machine.busy_threads` can be null (busy unknown) until a second reading. Only a measured zero means idle. A run that ends says `threads 4 to 12 of 28, 71% used`: the fewest and the most it was allowed, and its maximum.

A run can give back threads for a waiting run or one that started narrow. A test or compiler already running finishes. New work waits until enough have finished. The queue names the runs that could use the returned threads. A release does not guarantee they took them. The run can grow again when there is room.

On Linux, a Clippy build in `fastgate run` can gain and return compiler jobs while it runs. For example, `fastgate run api.lint` can start with four jobs and get more after another run ends. Build scripts still see the starting count in `NUM_JOBS`. Cargo keeps that count if it cannot open fastgate's jobserver. Inside `make -j`, Clippy can inherit a jobserver. Fastgate then omits Cargo's extra `-j`, which would cause a warning even on clean code. The queue's width counts the whole run. A low-priority build can share cores with a formatter, and jobs already compiling keep their memory until they finish.

A run with a database can use earlier measurements of the same tests from a whole run, a tests-only run or an earlier `gate`. A changed thread limit or a memory stop can rule that out. If only some tests still need to run, the full selection's average can raise their starting estimate but cannot lower it. A live reading can let the run use more of the memory already granted. If ready Rust tests need more memory than lint did, the run can ask for it even at its thread limit. The service keeps its own share.

For a build outside a normal run on Linux, use a range and start Cargo or GNU Make, for example `fastgate queue exec --threads 1-32 --memory 12GiB -- mise exec -- cargo test`. Direct calls and simple wrappers such as `env X=1 make`, `nice -n 5 cargo check`, `time` and `nohup` work when they pass the jobserver flags and descriptors through. The jobserver can change how many jobs start while the build is running. A shell wrapper, a fixed thread count, explicit job flags or an existing jobserver keep the starting width. The environment variable `FASTGATE_LEASE_THREADS` always records the starting value. Check `fastgate queue` for the current width.

Do nothing about these numbers in a normal run, because fastgate divides the threads itself and gives a run more when it can. Don't stop a run, start it again or change its config for more threads. Only a run that stays slow with a low `used` is worth a look: its tests wait for something, or few of them can run at once (`15_test-speed.md`).

If a stopped run leaves copies behind, use `fastgate queue why <run>` to see the service charge. A run that waits for that memory tries each copy and service once more itself. It never ends a service that a run uses. When the removal fails again, the report says why (`remains charged`): resolve that and use `fastgate resources gc`. A cancel cannot remove a copy.

With services, the queue chooses a starting width from the memory left for tests and the widest recent measured run of the same selection. Without measurements it uses the planned bytes per thread. When memory or other runs kept that width down, the live view and `fastgate queue` say so. For example, `Started on 3 threads with 6.0 GiB for its tests, 2.0 GiB per thread.` Other runs can hold threads, or the first tools may ask for fewer. Older grants can lack the reason. In `fastgate queue --json`, read `queue.running[].threads_max` for the most the run asked for, `threads` for its current grant and `cpu_threads` for measured use. The machine budget may leave less than the request. The original `start` gives `kind` and `threads`, plus `asked` for a thread shortage or `runner_memory_bytes` and `bytes_per_thread` for a memory limit. Use these numbers for calculations. The sentence in `start_reason` is for display.

On Linux, keep related checks together, for example `fastgate run api.unit api.db`. During a run with services, fastgate measures the runner while Rust cases run. When cases wait, the queue can grant several threads together if every running and new case fits at its full charge. Beyond that, once a case finishes, a fresh reading with enough spare memory can fund one more thread. If another run releases enough memory for a larger grant, the larger offer wins. When memory gets tight, new cases wait while the running ones finish. This uses the existing memory limit. Builds and whole suites keep their charges. Tools that read their thread count only at startup keep that width. Without a fresh reading, including on macOS, the usual charges apply.

A successful fresh run can teach the next one its wider grant. A thread borrowed from the reserve or a pending increase in memory does not prove a wider start. Compare `admission.threads` with `widths.entries` in `fastgate run api.unit api.db --json` to see how the grant changed.

On Linux a run with a kept service can start with less than it first asked for when the queue knows what one useful runner needs. The grant must still cover the full kept service, the other services that must run together, and that runner. For example, a 12 GiB request can start on 10.5 GiB with an 8 GiB service and a 2 GiB compiler job. If the displayed amounts round to the same number, the wait message gives the shortfall.

When a wait shows `4.0 GiB for the run and 9.0 GiB for its services`, the runner can spend only the first part. A shared service already paid for can make the extra memory needed smaller. On a memory stop, compare the limit with the grant and the named services. Use `--memory` on `fastgate queue exec` only.

On Linux the queue measures load on the CPUs the caller can use. For example, a build restricted to CPUs 0–3 leaves all four CPUs of a test run restricted to 4–7 available. A partial overlap counts the estimated share of the grant on the common CPUs. Memory, project limits and locks still apply across both runs. `fastgate queue` shows the whole computer. The number of threads a single run can use also depends on its CPU quota.

When fastgate knows which checks can start together, it asks for their threads first. For example, a parallel check with `after: [app.unit]` can ask for more threads once `app.unit` ends. The queue may have given those threads to another run meanwhile. A run keeps the memory its live programs might still use, even after some of its threads go back.

When Rust groups share threads, listing tests, rerunning failures and trying untimed tests come first. Among timed tests, a group with no test running gets a free thread before another group gets an extra one, if the test fits in memory. Otherwise the longest test goes first.

**A project's config has no number of threads and no memory**, because a number that fits one machine is wrong on the next. fastgate divides the machine between the runs, and a run's threads between its checks: each gets as many as it can use, by what it needed before.

| To | Do |
|---|---|
| run the tests of one group one after another | `parallel: false`. The build before it still uses more threads |
| let a `custom` use several threads | read `$FASTGATE_LEASE_THREADS` in it. fastgate sees the name in `run`, `env` or `wrap`. When only a script names it, write `parallel: true`. Any other `custom` counts as one thread |
| give a service room for all tests | size it for many: a Rust or Vitest group starts up to one test for each thread, and a Rust group more while a core is idle. `at-once` in the service holds the number down (`18_resources.md`). When too many at once made tests fail, fastgate finds out by itself (`07_flaky-and-slow.md`) |
| have fewer compiler jobs | Nothing: fastgate sets them from the threads and the memory of the run. A number in the config would hold on every computer. |
| keep the tests fast | Don't start fastgate under `taskset`. It limits the tests too, and fastgate can't leave those cores. |
| share a test database | Set `at-once` in the service (`18_resources.md`). A shared database needs no `checks.parallel=false`. |
| keep one run small, when the user asks for it | `--max-threads`, `--max-memory` |
| keep more of the machine free for everything else | `reserve` in `~/.fastgate/fastgate.yaml`, on the user's word |

For a Rust build, fastgate budgets 1.5 GiB per compiler job when at least 15 GiB remains after other suites and room for a test case, and 2 GiB otherwise. For example, 15 GiB can fund ten compiler jobs if the run has ten threads. Doctests keep the 2 GiB charge.

fastgate fills only its own names into a command, so read the variable in a shell: `run: [sh, -c, 'mytool --jobs "$FASTGATE_LEASE_THREADS"']`.

**Memory:** the first run asks for 4 GiB, or 2 GiB for each thread. Later ones ask for what earlier runs used. Each service that is started adds its own (`18_resources.md` § Memory). A run that is stopped at its memory limit runs once more by itself, with more memory or else with half the threads. The warning FG8038 says so and why. It does not when a test had failed before the stop, or when it runs inside another run. When the command still ends with FG8024 or FG8027, read the message:

| The message says | Do this |
|---|---|
| the next run waits up to `<time>` for `<size>`, and gets `<more>` when that is free | run the same command again |
| extra tests ran, so the next run tries those groups without extra tests | run the same command again. It keeps its threads (`07_flaky-and-slow.md`) |
| the run already had about the most that it may have, so the next one gets fewer threads (FG8039) | run the same command again |
| the same, without a number of threads | it ran on one thread. Let the tests use less memory, or tell the user about `reserve.memory` |
| the machine was short of memory | wait until `fastgate queue` shows free memory, then run again |

When measured suites wait together, fastgate can divide free memory and threads if that would get the last answer sooner. The tightest limit applies, including the machine’s own budget. A running suite keeps its grant.

For example, four worktrees starting `fastgate run web.unit` on 16 CPUs can each get 4 threads and about 7 GiB when 28 GiB are free and the recorded minimum fits. A suite stopped at a smaller grant repeats once with the memory it could get alone (FG8038). A real failure, failed cleanup or interruption rules out that retry. Read the final exit code and both starts under `widths` in `fastgate run web.unit --json`.

## The reserve

A run that holds no threads yet can skip a quarter-second CPU measurement when no other run holds threads and the CPU use measured during startup and the current runnable count both fit in the reserve. For example, with two threads reserved, one busy thread outside fastgate need not delay the grant. If startup was too short to tell, fastgate checks again partway through the wait. A busy machine can still need the full measurement.

In CI, fastgate uses all CPUs and memory by default. Each explicit setting wins independently. On a dedicated server outside CI, the user can give fastgate the same maximum in `~/.fastgate/fastgate.yaml`.

```yaml
reserve: {cpu: 0%, memory: 0%}
```

This still leaves 1.5 GiB available before starting new work. Set `memory-floor: 0%` under `reserve` only if the user also wants to remove that protection. Other programs can slow down or run out of memory. To leave just one CPU free, use `cpu: 1`. Check `fastgate queue` or `fastgate doctor` for the source of the settings. The run log and `reserve.source` in JSON also show it.

To use the whole workstation, choose **All of this computer** for both **Cores tests may use** and **Memory tests may use** in `fastgate setup` or in the live settings. The two choices are independent. The bars show the recommended amount and the maximum. A saved change applies to the queue and running suites in that home. Busy workers finish before a smaller share takes effect. A running process keeps its memory limit. An older fastgate in the queue may still use the reserve recorded at the start.

On a workstation, fastgate normally leaves a quarter of the threads free, and the smaller of 8 GiB and a fifth of the memory. `reserve` in `~/.fastgate/fastgate.yaml` sets it. It changes the runs of every project, so the user chooses. A project can't set it (FG2038).

```yaml
# ~/.fastgate/fastgate.yaml
reserve:
  idle-cores: lend   # a run that is alone may also use the threads that are kept free
  priority: low      # builds and tests give way to every other program
```

- Do not set `lend` without `low` on a machine that someone works at, because a run then takes every core at the same priority as the desktop.
- `--set reserve.cpu=0` changes it for one command. On a machine kept for one job, such as a CI runner, that gives the run the full width. Elsewhere ask the user first.

## Check the machine: `fastgate doctor`

`fastgate doctor` shows what fastgate can measure here: disk writes, RAM cache usage, and the space of each checkout. Run it when a run stops for memory or disk, and tell the user its advice.

- `fastgate doctor --ram-retained-mib <n> --ram-peak-mib <n> --ram-checkouts <n>` helps to choose `ram.budget`, which only the user sets.
- Under a Linux memory limit, the queue counts clean inactive file pages as available. Dirty pages, pages being written and active files stay charged. For example, a 4 GiB request can fit with 1 GiB free and 4 GiB of clean inactive files. If the slice still lacks room, the queue skips RAM cache entries last written outside it. When ownership is unclear, it stops at the first folder that releases no room in that slice. A grant needs a fresh reading.
- `fastgate doctor --fix io-accounting` lets systemd count what each run writes. It asks for a yes and the password, so only the user runs it.

## RAM cache on Linux

Recommend this when someone often edits and tests Rust code and wants fewer SSD writes. It uses spare memory between runs. Saving files and compressing or unpacking test programs take CPU time, so an edit can be slower. Leave it off if builds already use nearly all the available memory.

**The user decides the size, and fastgate accepts any.** It recommends at most a quarter of the memory. Below 32 GB it recommends leaving the RAM cache off. Above that it only warns, because tests cannot use the memory that builds keep. `fastgate setup` and Settings in `fastgate tui` offer every size on every Linux computer. Never tell a user that their computer is too small for this: give the recommendation and its reason, and leave the choice to them.

**For Rust builds, start with an 8 GiB RAM cache limit.** Smaller settings are accepted, but a busy cache may keep writing files back to disk. On a machine with 32 GiB and one active worktree, start with the example below if `fastgate doctor` shows enough room. Only the user sets this limit. It is off by default. `fastgate improve` proposes one (FG6929) where the records show that it would help, and says when a project never uses the cache for Rust builds (FG6928).

```yaml
# ~/.fastgate/fastgate.yaml
ram:
  budget: 8GiB
  empty-after: 4h
```

The RAM cache limit applies across checkouts. The queue counts retained files and room for active writes. Linux often gives `/dev/shm` half of RAM. If a 90 GiB budget exceeds the disk’s capacity, Setup and Doctor show the command the user can run to enlarge it until reboot, `sudo mount -o remount,size=90G /dev/shm`. It may ask for a password. Never run it for the user.

Set `ram.budget` to `0GiB` to turn it off. On the next command, fastgate releases idle cache entries last claimed by this home. Other homes keep their builds and the shared shutdown saver stays on while any build needs saving. All worktrees share the budget. Each keeps its own compiler files.

### Which recipe folders can use it

A recipe block can offer a private directory with `ram-folder.variable`. See `21_recipes.md` for the conditions. The owner’s limit and idle timer apply to Rust and recipes together. Clearing the cache discards these working directories. `fastgate cache clear-ram --json` reports `freed_bytes`, including `rust` and `recipes`.

The live Disk page counts recipe steps separately from Cargo builds. In `fastgate status --machine --json`, `status.commands.recipe_cache` lists each day and project that requested a folder. `in_ram` and `on_disk` count steps. `ram_bytes` counts allocated bytes of new or changed files still present at the end. When `unknown` is positive, the byte count is a lower bound. Reusing a step adds no writes. These amounts exclude temporary files that were removed during the step.

### Which Rust builds can use it

Every build folder inside the checkout, also one that the project names itself:

```yaml
# .fastgate/languages/rust.yaml
target-dir: target/tests
ram-test-programs: true  # only if tests can run from a different folder
```

`ram-test-programs` defaults to `false`. It needs fastgate 0.12.1, so raise `min-version` with it. Set it only in the project's Rust language file. It allows test programs in the checkout's own build folder to move to RAM. A test that locates files relative to `current_exe()` will look in the RAM folder, and an isolated runner may not see that folder at all. Leave it off in either case. The setting does not change shared build lanes.

A `build-type` of the project's own can use it too, and so can builds with values such as `CARGO_PROFILE_TEST_DEBUG`. Only incremental builds have files for RAM. A `release` build is not incremental unless `Cargo.toml` says `incremental = true` for it.

Other builds stay on disk. `build_placement_reason` in `fastgate run --json` says why:

| The reason | Do this |
|---|---|
| the build folder is outside the checkout | name a folder inside the checkout |
| a link leads the build folder out of the checkout | put a real folder in its place, or name another one |
| a variable of the shell names the build folder | unset `CARGO_TARGET_DIR` and `CARGO_BUILD_TARGET_DIR`, or write `target-dir`, which wins over both |
| Cargo's settings have a `build-dir` or a platform to build for | take out `build-dir` and `target` in `.cargo/config.toml`, `CARGO_BUILD_BUILD_DIR` and `CARGO_BUILD_TARGET` |
| Cargo's settings name a compiler or a wrapper for it | take out `rustc`, `rustc-wrapper` or `rustc-workspace-wrapper`, or a variable such as `RUSTC_WRAPPER`. Cargo takes only one wrapper, and RAM needs it |
| the configured wrapper controls its own Cargo environment | that is `wrap`. Write `wrap: []` on the groups that can do without it |
| the first build keeps its incremental files on disk for recovery | run again after the next edit. When it stays so, something deletes the build folder, or incremental builds are off |
| no earlier build of it on the disk | nothing. It counts crates that were never built in this folder, or whose files had to leave the RAM. Their next build can use it |

The checks of a run and a plain `cargo` call can share the folder, as they share `target`. In the example above, Cargo still finds its programs under `target/tests`. On Linux a file there can be a link into the RAM cache. Read or copy the file through the link. Archiving just the link does not preserve the program. After RAM loss, plain Cargo rebuilds missing outputs.

### What stays in RAM

- The first build without a measurement stays on disk. Rust test builds in `run` and `merge` share measurements. The queue takes the nearest measured job count at or above the requested count, or the highest measured count if all are lower. It leaves room for the highest recent peak at that count plus 25%.
- Later builds can keep incremental compiler files in RAM, both for a checkout’s own build folder and for a shared build lane. Compilers get room first. After fastgate has measured their files, a lane can use spare room for workspace libraries, test programs and their Cargo records if the memory disk allows execution. In a checkout's own build folder, fastgate can keep a local crate's Rust archive in RAM, and its test program with `ram-test-programs: true`. This needs a private user runtime directory and a known Cargo unit layout. Programs also need an executable RAM disk. Metadata, external dependencies and standalone binaries stay on disk.
- Each compiler asks for 1.5 times its own last measured size. A library and its test harness ask separately. When other checks are named, Cargo can build a crate once more with other features below it. Such a new build asks by the size of the crate's largest other build of the same kind in that build folder. If the size is unknown or there is too little room, the compiler writes to disk. It can still read its latest finished work in RAM. The next request counts actual growth.

### When idle RAM cache entries expire

Each checkout has its own clock. Run `fastgate config explain ram.empty-after` to see the setting and where it comes from. `ram.empty-after` defaults to `4h`. Set it to a positive duration such as `45m`, or `never` to disable timed cleanup. The systemd user manager runs a one-time timer. Without a user manager the next fastgate command clears expired entries. A run waiting for memory can reclaim idle checkouts immediately even with `never`.

Check `fastgate doctor --json` under `ram_cache.checkouts`. An active checkout has no `idle_ms`. A null `empty_in_ms` means no countdown. The live view’s **Machine** panel shows the total held in GiB. Hover over the clear button for the limit, reserved growth, and the Rust and recipe amounts. **Clear RAM cache** (shortened to **Clear RAM** or **Clear**) asks once. The command `fastgate cache clear-ram` acts immediately. Both skip active checkouts and compiler readers, and apply the same save rule as shutdown. The amount freed can be smaller than the total shown.

### When space runs short

Before sending a compiler to disk, fastgate can free room immediately by dropping whole idle worktrees from the cache, oldest first. This works when nothing in those worktrees needs saving. Fastgate clears the files in the background.

When a save is needed, one low-priority worker moves idle outputs to disk first. For checkout builds it copies each current file once, keeps its time and replaces the link atomically. The saving comes from several edits before the copy. A single edit can cost as much as building on disk. For shared lanes it compresses test programs and restores them before listing or running tests. It then takes the compiler files of one idle worktree at a time.

If one worktree fills the cache on its own, fastgate makes room for the next edit by releasing compiler files from packages that this run has left untouched, least recently used first. Compilers can keep working on disk without waiting for a save. If the memory disk fills mid-build, only that compiler retries on disk.

Fastgate saves changed compiler files when the latest builds of a package’s unsaved units took at least a minute of compiler time in total. For example, two edits that each take 35 seconds to rebuild the same unit count as 35 seconds. Two different units taking 35 seconds each count as 70 seconds. The same rule applies at shutdown. When you return to an older worktree, the first edit can take longer because Cargo has to redo work that fell below the cutoff.

While RAM holds unsaved work, `fastgate doctor` names the temporary systemd user unit `fastgate-save-ram.service`, which can spend up to 30 seconds saving it at logout or shutdown. After a restart, Cargo reuses the saved files. After a crash, an interrupted save or a restart without a user manager, Cargo rebuilds what is missing. A crate whose only files were in RAM then compiles from the start once.

### Check a run

In `fastgate run --json`, a target with `build_placement` set to `ram` can still have individual compilers writing to disk: `ram_cache.rust.units` counts every crate build that asked for RAM notes and `ram_cache.rust.units_in_ram` counts how many stayed there. When only some stayed in RAM, `build_placement` stays `ram` and `build_placement_reason` gives the counts and the most frequent fallback reasons; when none stayed in RAM and `output_admitted_bytes` is 0, `build_placement` falls back to `disk` (or `lane`) with the same reason. Read `build_placement_reason` for the lane or the reason the build stayed on disk. § Which Rust builds can use it says what to do about each reason. Check `ram_cache.rust.notes` for individual fallbacks and reservation overruns. The run’s `ram_cache.rust.save_bytes` counts bytes the background saver copied to disk. It skips compiler files when the disk copy is as new or newer.

A target's `ram_write_bytes` is what its own compilers wrote to RAM, which `write_bytes` does not hold. It is null when nobody measured it, and absent for a build on disk. To see what the RAM cache keeps off the SSD over days, read `commands.written` of `fastgate status --machine --disk --json`, or open the page Disk of the live view.

Use `ram_cache.rust.output_admitted_bytes` to see the size of libraries and programs newly kept in RAM. Reusing an output adds nothing. `ram_cache.rust.output_spilled_bytes` counts bytes written when outputs move back to disk. A program may be compressed, and an output moved to disk today may have entered RAM on an earlier run. Background copies also appear in `save_bytes`, so do not add the counters together.

## Run another command in the queue

`fastgate queue exec -- <command>` runs any command under a lease. Use it for a project's own heavy steps, such as a release build, so they wait their turn too.

```sh
fastgate queue exec --threads 1-4 --memory 8GiB -- make docs
```

- The default is 1 thread, and 1 GiB for each thread. `--memory` is a hard limit here.
- The command finds its number of threads in `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL`, `CTEST_PARALLEL_LEVEL` and `PYTEST_XDIST_AUTO_NUM_WORKERS`, which `pytest -n auto` reads.
- `--no-wait` exits 3 in place of waiting. It exits 1 when the command exits with any code other than 0.
- `--estimate <key>` uses the peaks of earlier runs with the same key, so a command that asks for much and uses little waits less.
- Inside a run it takes its threads from that run. A request for more stops with FG8006, so ask for a range.

## End a run

`fastgate queue cancel <run>` ends a waiting or running run, and `--project <id>` every run of one project. Cancel only runs that you started.

- Ctrl-C and `queue cancel` let the run clean up: each process gets one `SIGTERM`, then up to 10 seconds. Do not kill it meanwhile. A second Ctrl-C kills at once. On Windows a stopped run is killed.
- On Linux, fastgate signals parents before their children. If a cleanup script starts a shell and exits, fastgate signals that shell before the program it is waiting for, so its `TERM` trap can run.
- When the fastgate command dies, such as when a tool's time limit kills it, its tests and builds are killed at once. You need not cancel it.
- After the first failure fastgate stops the checks beside it in the same way.
- When a run stays in the queue although it ended, the next waiting run settles it. `fastgate queue` names the command that does it now (FG8015: try again later).

## `fastgate status`

- `fastgate status` shows the last result of each check in this worktree, with its time, its filter, and how many paths changed since. Use it to see what is already proved before you run again.
- `fastgate status --machine` lists the newest 100 runs of every project, `--runs N` lists N.
- `--disk` also measures each worktree's build folders. `unknown` says why it could not be read.
- `--json --activity <days>` (1, 7, 30 or `all`) adds up the kept commands of those days. Ask for it only when you need it, because it can be megabytes.
