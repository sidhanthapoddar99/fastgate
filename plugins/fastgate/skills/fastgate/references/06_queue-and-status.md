# The queue, and what `fastgate status` shows

Run `fastgate queue` or `fastgate status --machine` from any folder. Project status requires a `fastgate.toml`. A fastgate run takes a share of threads and memory, called a lease, before it builds or tests. While the machine is full, the run waits its turn. There is one queue per user account, so your run may wait behind another agent's run in another repository.

## Why a run waits

A waiting run prints a line such as `run <id> waiting (place 1): it needs 1 thread and 0 are free`. This is normal, and the run starts by itself when its share is free. From 0.8.1, `fastgate queue`, `fastgate queue why` and `fastgate status --machine` name what it waits for before the numbers, such as `for memory` or `for a build folder`, in the words that the end of a run and the live view use too. Do not kill it and start it again, because a new run goes to the back of the queue.

A command whose stored passes answer everything never joins the queue, so it ends at once on a full machine. `run` does this, and so does a gate of the tests alone, such as `gate --test-all`. `lint`, `typecheck` and the whole `gate` do it too, when every unit kept a pass: a gate asks the queue as before when a lint or type tool printed a warning last time, because only a run without findings keeps a pass, or it selects such a tool's unit with `cache-inputs = "never"`. A command unit or a test target with that key does not hold it up (`04_reuse.md` § A gate with nothing else to run).

The queue shares CPU across runs. Once a run has started and the machine has a full sample, the queue can give idle CPU to another run. Until then it counts the whole grant. It keeps the full memory charge even when the run uses less. A run can also give back threads permanently as targets finish.

What other programs keep busy beyond the reserve comes off the threads that runs can get. On a full machine even a run that needs 1 thread waits, although no run or only idle ones hold threads. From 0.7.1 the line then says who takes them: `it needs 1 thread and 0 are free; other programs use 30 of 32 cores, fastgate's runs 2`. A build or a test started without fastgate counts as another program. Start it through fastgate, or wait for it. A smaller `threads` on a run that holds idle threads does not help here. `fastgate analyze run <ID>` still shows the line afterwards. It names nobody while fastgate has no measured load yet, or when the runs alone fill the budget.

A suite that would take long on the few threads it is offered waits up to 10 s for more (§ Limits for one target).

A `fastgate run` that started on fewer threads than its targets can use takes more when another run gives threads back and no run waits for them. On Linux with a user systemd manager its memory limit grows along; elsewhere its first memory grant caps the growth. Targets that start later use them, and so do the cases of a running Rust target. While a core is idle, more of those cases can run than the run has threads (`02_config.md` § Rust targets, at `threads`). A command that already runs keeps the threads it started with, because it read its count when it started.

A run that holds its share can still wait before each command it starts: while the machine has less free memory than the memory floor, or while programs stall for want of memory and less than a quarter of the machine's memory is free. Before 0.8.0 such stalls held it back however much was free. From 0.7.1 it says so once a wait has lasted a second. The progress line, the run's log and the run's line in `fastgate queue` show `<target> waits for room to start a command: <what is lacking>` while it lasts. The end of the run says `fastgate waited 20s for room to start a command: …` for the target. The wait counts neither as the command's time nor against its time limit. The target's own time stands still too while nothing else of the target runs, a hook of its database included. All waits of one target, step or check unit together last at most its time limit. Then it ends with FG8011 and exit 3, because its command never started. Do not stop such a run. It goes on by itself once memory is free.

From 0.8.0, the same places name a test that has gone on far over its usual time: `<target>: <test> has run 2m03s, usually within 400ms`. Such a run waits for that test and not for the machine. Read `07_flaky-and-slow.md` § A test that hangs.

| Command | Shows |
|---|---|
| `fastgate queue` | what runs and what waits, in every project, and who started each: an agent, you, CI or a script |
| `fastgate queue why <run>` | what a waiting run waits for, and behind which runs. A run that holds its grant but still waits at the resource check before it starts shows as waiting too, with its grant |
| `fastgate status --machine` | the queue, the load on CPU, memory and disks, recent runs, and what fastgate can use on this machine |
| `fastgate tui` | the same as a live view; its Vulnerabilities page shows every project's findings |

- The wait counts against the target's `timeout`. A run that is still waiting then ends with FG8011 and exit 3, because nothing started. For a run of several targets the longest of their limits counts (from 0.8.0; before, the first target's).
- fastgate starts no new run while a disk it writes to is almost full (`[reserve] disk-floor`). Free some space then. From 0.7.1 a run that has its share goes on, because its wait would free nothing, and its end says once what the disk had left (FG8036). It starts no further command on a disk with less than 1% or 512 MiB free, whichever is less, and what did not start ends with FG8037 and exit 3. Between the cases of a Rust target it looks every five seconds, so a few more can still start on a disk that just filled up. A command that stops a service of the run still starts.
- Once a run has waited for 10 minutes, no newer run may pass it (`[reserve] starve-after` in the global config). A run that waits for room below a memory limit of its own, such as a systemd slice or a container's limit, holds back only the newer runs below the same limit (from 0.8.0). So does a gate that waits for room below its own `--max-memory` or `--max-threads`: only newer runs of its checkout wait for it (from 0.8.0).

## How memory is asked for

fastgate decides by itself how much memory a run gets:

1. The first run asks for 4 GiB. With many threads it gets more, 2 GiB for each thread, as far as the machine's budget allows. Above what it asks for it gets at most half of what is free, so another run can still start beside it.
2. Later runs ask for what earlier runs used.
3. After a run was stopped at its limit, the next one asks for that much and gets twice as much when that is free. From 0.8.0 a gate does not wait for the next one: it asks once more in the same command, for at least twice as much, and says so (FG8038). When a stopped run had about all it may have, there is no more to ask for. From 0.8.0 the next run then gets half the threads (FG8039), and a gate runs again so at once. What each thread of that run used says how many threads fit, so the number grows again by itself. When a test had failed before the stop, the gate does not ask again. It ends with exit 1 and names the test.
4. A run with containers waits until they fit beside one compiler job (2 GiB) in a Rust run, or one process (1 GiB) in a pytest run. Beside a kept service it waits for all it asks for.
5. A new `parallel` on a target starts a history of its own, and so does another `--max-threads` on a gate, so such a run asks as a first run does.

A run waits up to ten minutes (`[reserve] starve-after`), or half the target's `timeout` when that is less, for the limit an earlier run was stopped at or for what one used. Then it starts on what is free, from three quarters of what it asks for. It does not wait at all for a limit or a use within a tenth of the most it may get. For less than those three quarters it waits until the target's `timeout`. Each line of the wait names the amount as `job <size>`, and what an earlier run used or was stopped at.

So when a run stops for memory (FG8024, FG8027), read the message and do what it says:

| The message says | Do this |
|---|---|
| the next run waits up to `<time>` for `<size>`, and gets `<more>` when that much is free | run the same command again. If it waits long, `fastgate queue` shows what holds the memory |
| the run, or an earlier run, already had about the most its limits allow, so the next run gets at most `<n>` of its threads | run the same command again. If it is stopped on one thread too, tell the user: only a smaller `[reserve] memory` in the global config lets a run have more |
| the same, without a number of threads | the target ran on one thread. Let its tests use less memory, or tell the user about `[reserve] memory` |
| the machine was short of memory | wait until `fastgate queue` shows free memory, then run again |

## Check the machine: `fastgate doctor`

`fastgate doctor` shows what fastgate can measure on this machine: whether disk writes are counted, the memory Rust builds may keep, and the disk space each checkout takes. Run it when a run stops for memory or for disk, or when `fastgate status` shows writes as `unknown`, and read its advice to the user.

- `fastgate doctor --ram-retained-mib <n> --ram-peak-mib <n> --ram-checkouts <n>` says whether that many checkouts' kept builds fit beside one active build. Use it to choose `[ram] budget`, which only the user sets, in the home's file.
- `fastgate doctor --fix io-accounting` lets systemd count the bytes each run writes. Without it, most runs show `not recorded` for what they wrote, because fastgate can count it only while one target runs alone. It shows the change, asks for a yes, and `sudo` asks for the password. It works after the user's next login. Only the user runs it: in a terminal, or on the live view's page Global, where `f` on the row that is off, or a click on its button, runs the same command. The view steps aside for it, passes on what is typed and keeps none of it, and the command ends with the view.

## Limits for one target

A project's config has no limit in threads or memory. A run may use the whole machine except what `[reserve]` in the global config keeps free, and fastgate divides that between the runs. To keep more of a shared machine free, the user makes the reserve larger. To hold one gate down, use `--max-threads` or `--max-memory` (`03_commands.md`).

| Key | Effect |
|---|---|
| a `command` target that reads its number of threads from `FASTGATE_LEASE_THREADS` | it can get all of the run's threads, and beside other targets its part of them, as a test target that says nothing (below). fastgate sees it by itself where `command`, `env` or `wrap` names the variable. When only a script names it, write `parallel = true`. `parallel = false` keeps the command on one thread |
| any other `command` target | it counts as one thread, because fastgate cannot see how many it uses. With `copies: 3` in its resource file it counts as three, one for each process (`18_resources.md`) |
| `parallel = false` on another test target | its tests may not run beside each other, so it runs them on one thread. A target that builds first still builds on more |
| an old `[share]`, before 0.8.0 | it capped what all worktrees of the project held at once. fastgate no longer reads it, says so once per run (FG2033), and `fastgate config migrate` takes it out |
| an old `threads = <n>`, before 0.8.0 | a number of threads is no setting any more, because a number that fits one machine is wrong on the next. fastgate still reads it: `threads = 1` as `parallel = false`, and a larger number as `parallel = true`. One warning per run (FG2033) says so, and `fastgate config migrate` writes the word where it changes something and takes the number out elsewhere. Each target that had a number runs once more after the update. If a suite that starts a service of its own turns red then, the number had kept its workers within what the service has room for: size the service for all of them (the next row). Two commands of one run that build in one folder with `cmake --build` or `ninja` need no number to stay apart, because fastgate runs them one after another when their own words name the folder. Where a script or another tool builds, build once in a `[step.<name>]` that both `needs` (`02_config.md` § Preparation steps) |
| a service of fixed size that a test target starts itself, such as a storage server in its `wrap` | give it room for every worker, and not for the workers of one machine, because the count grows with the machine. A pytest target with `worker-urls-env` starts at most 15 workers, so room for 15 is enough on every machine. A pytest target with `copies: { min, max }` starts at most `max - 1`. Any other test tool starts up to one for each thread that the target gets, and a Rust target can run more cases than that while a core is idle, so leave ample room. Use `parallel = false` only when the service can serve one test at a time |
| a test target that says nothing, from 0.8.0 | it gets as many threads as it can use. A pytest, Vitest, Jest or Bun target can use one for each test that a full run of it had, and one that builds first can use all of the run's. Its tool keeps the count it starts with, so beside other targets it gets the part of the threads that its work is of all the work, and all of them end at about the same time. One large suite beside small ones gets nearly all threads, and of 90 equal targets as many run at once as the run has threads. Its work is what a full run of it took before: its time, its core time or the times of its tests added up, whichever is the longest. The work of a part is the times of its tests added up, and a part that is one command counts as one test. Any other part also gets at least the square root of the run's threads, because its tests do not say how long its tool loads before them. A target that has not run yet gets at least the square root of the run's threads, such as 8 of 64. No target waits for more than half of what it can use, and one that would end before any running target frees a thread starts on what is free. Before 0.8.0 it could start on a single thread and stay there, however large it was. A pytest target with `split = false` runs in one process, or in as many as its own `args` say, so it waits for one thread only |
| the cases of a Rust target | it starts on one thread when no more are free, and its cases take more threads as they free up. With `parallel = false` they run one at a time. The cases of all Rust targets of a run share its threads and memory: a free thread goes to the longest case that waits, after those that failed the last time. Doctests start once half of the threads they can use are free |
| the width of a Rust build | the same with `parallel = false`. The Rust targets of one run build one at a time, each on all of the run's threads and at a low priority, so the tests beside it keep their speed. On Linux, a build that runs takes the threads and the memory that the run gets later, after the cases that wait for memory, and `compiler_jobs` in `--json` says how wide it was. Elsewhere it keeps the count it starts with. For fewer compiler jobs, set `CARGO_BUILD_JOBS` in the target's `env`. A job count or a jobserver that the target's `wrap` sets is kept, and the build then does not grow. Neither does a build whose `wrap` leads to other files, such as in a container, or changes the arguments. When no look for a stored pass told that, such as with `--filter`, a build that starts with fewer jobs than it could use starts the `wrap` once to ask. Waiting for another target's build does not count toward the target's `timeout`. The build and the Rust and pytest cases beside it share the run's memory: 2 GiB for each compiler job, 1.5 GiB for each Rust case and 1 GiB for each pytest process. In a plain `fastgate run` without services, a case is charged at most its thread's part of the memory. In a run of several targets a build leaves room for one case, so 8 threads and 16 GiB build with 7 compiler jobs. The build of a run's only target leaves none and gets 8. What does not fit waits. A gate, or a run with services, whose memory cannot hold one compiler job stops with exit 3; a plain run then builds with one job |

Most test tools keep the number of threads they start with. So a whole test run that is offered fewer than a quarter of the threads it could have, or fewer than 2, waits a moment for more. Only the time in which it is offered some threads counts. It is up to 10 s for a run fastgate has not measured yet, and for a measured one a twentieth of its best time, from 1 to 10 s. The run starts as soon as enough threads are free, and after that moment on what is free. `fastgate queue` then says "it waits for 6 threads, 1 is free, and it starts on what is free within 8s", and `--json` gives the reason `narrow` with `need`, `free` and `within_ms`. These never wait for more threads:

- a run with `--filter` or `--case`;
- a run with a fixed number of threads;
- a run that fastgate expects to end within 10 s on the threads that are free;
- a run whose own deadline is less than 10 s away, or a measured one whose targets all have a `timeout` of 20 s or less.

A run may wait longer than 10 s in all. When fastgate expects another run to end soon, and this one gets done sooner on that run's threads than on the few that are free now, it waits for that run first. That wait uses up none of the 10 s. It ends once the run has been in the queue for ten minutes (`[reserve] starve-after`), or for half of the longest `timeout` of its targets when that is less, and the run does not wait for one that it expects to end later than that (from 0.8.0). fastgate expects a run to take as long as the last run of the same targets, and longer on fewer threads than those targets can keep busy (from 0.8.1). A run that is past that time counts for a quarter of it more, and from twice that time on no run waits for it.

Of two such runs the older one starts first. A run with `--filter` still goes ahead of both.

A running run takes no more threads while another run waits for threads. For the first run that waits for a slot, a lock or another run's build it leaves a quarter of the threads that run could have, and the memory it asks for.

The cases of a run of Rust tests also spread over threads that other programs leave free, and the memory limit grows to at most what a run that starts at that moment would get.

While a core is idle and the run's own memory is used up, a run of Rust tests borrows memory for the next case. It borrows at most half of what is free, nothing while the machine is short of memory, and nothing that a waiting run could start with. The rest stays free for a run that asks for as much as this one did. The loan goes back as the cases end, sooner when another run waits for memory. `fastgate queue` counts it as memory of the run. A run whose own services hold a part of its memory borrows none.

fastgate fills in only `{junit}` and `{file}` in a command, so read the variable through a shell, and leave `parallel` out: `command = ["sh", "-c", "exec mytool --jobs \"$FASTGATE_LEASE_THREADS\""]`.

By default fastgate sets aside a quarter of the threads and the smaller of 8 GiB and a fifth of memory, subject to the memory floor. The reserve reduces the total budget once. Available memory must also cover the new job, the live memory floor and what the running jobs may still take: their grants, less what their programs hold already (before 0.7.1 the full grants). `[reserve]` in the global `fastgate.toml` sets it. Change it only on the user's word, because it changes every project's runs. A project file cannot set `[reserve]`: it stops with FG2038.

Two more keys of `[reserve]` say what fastgate leaves to a machine at work. They are for the user to choose, on the live view's Global page or in `fastgate setup`:

```toml
[reserve]
idle-cores = "lend"  # a run that is alone may also use the threads the reserve keeps free
priority = "low"     # builds, tests and checks give way to every other program
```

- `idle-cores` is `keep` by default. With `lend`, `fastgate run` and the test rung of a gate use every thread that other programs leave, as long as no other run holds or waits for threads. Lint and typecheck keep the usual width. A run of a single target borrows only when that is a Rust target, because every other tool reads its width once, as it starts. A gate with one test target does not borrow. A loan brings no memory. A run borrows only as many threads as the memory it has holds: by the 2 to 4 GiB planned for each thread until, with `lend` set, a green run or gate of the same targets ran them all itself, and by what each thread used there from then on. So the first run of a selection may stay at its usual width, and so does the next one after a stop for memory.
- When a second run comes, the first starts nothing above its even part of the usual budget and gives threads back as its running targets, or the cases of a single Rust target, end. The second run starts then, not at the end of the first, but it can wait for one long target. The first run gets slower.
- `priority` is `normal` by default. With `low`, everything a run starts has a lower priority: `nice` 10 on Linux and macOS, "below normal" on Windows. Rust builds are a step lower still. A container keeps the priority Docker gives it. A test with a tight time limit can run over it while other programs work.
- Do not set `lend` without `low` on a machine someone works at: a run then takes every core at the same priority as the desktop.

One command can change the reserve for itself with `--set reserve.cpu=<value>`, `--set reserve.memory=<value>` or `--set reserve.memory-floor=<value>`, with the values `[reserve]` takes. `run`, `gate`, `lint`, `typecheck`, `check`, `queue exec` and `db session` take them. On a machine kept for one job, such as a CI runner, `fastgate run --set reserve.cpu=0` lets the run take the machine's full width. Other runs' grants, `[share]` and the process's own limits still apply, and no pass key changes. Elsewhere, ask the user first, because the reserve is the room the user and other agents work in. `fastgate config show --set reserve.cpu=0` names the flag as the source, and `run --json` has the settings in force as `reserve` (`08_json-and-exit-codes.md`).

## Run another command in the queue

`fastgate queue exec -- <command>` runs any command under a lease, with swap off. Use it for a project's own heavy steps, such as a build, so they wait their turn too.

```sh
fastgate queue exec --threads 1-4 --memory 8GiB -- make docs
```

- The default is 1 thread, and 1 GiB for each thread. Here `--memory` is a hard limit, so give more when the command stops for memory.
- `--no-wait` exits 3 instead of waiting.
- A range such as `1-4` may wait to start on 2 threads rather than 1, because nothing measured the command: up to 10 s while another run may free some, else up to 1 s. With `--no-wait` or `--edit` it starts on what is free.
- The command finds its thread count in `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL`.
- It exits 1 when the command exits with any other code than 0.
- `--estimate <key>` uses the peaks of earlier runs with the same key, so a command that asks for much and uses little waits less.
- `--set` takes only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor` here. Any other key stops with FG2038.
- Inside a run, as in a target's own command, `queue exec` takes its threads from that run's grant. A request for more threads than the run holds stops at once with FG8006 and exit 2, instead of waiting, because a run's grant never grows to meet such a request. Ask for a range, such as `--threads 1-4`.

## End a run

`fastgate queue cancel <run>` ends a waiting or running run. `fastgate queue cancel --project <id>` ends every run of one project. Cancel only runs you started.

On Linux and macOS, Ctrl-C and `queue cancel` let the run clean up. Each process of a target, or of the command of `queue exec`, gets one `SIGTERM` and then up to 10 s, and what is left is killed. So a stopped run can take a few seconds to end. Do not kill it meanwhile. A second Ctrl-C, half a second or more after the first, kills the targets at once. On Linux the run still reports what had ended by then. On Windows nothing can ask a process to end, so a stopped run is killed.

When the fastgate command that started a run dies, such as when a tool's time limit kills it, the run's tests and builds are killed at once. You need not cancel it before you start again.

When one target fails and fail-fast stops its sibling targets, fastgate sends `SIGTERM` on Linux and macOS to suites launched as a command (scripts, pytest, Vitest, Bun, `go test` and the like) and waits up to 10 s for each sibling's process tree to clean up and exit (ending the moment the tree exits), then kills what is left. Siblings stop in parallel, so a suite that ignores `SIGTERM` adds at most one 10 s wait across the run. fastgate's own native Rust case runners keep the immediate stop on every platform, because a Rust test binary's default action on `SIGTERM` is to exit. On Windows, Job Objects have no polite stop signal, so stopped siblings are ended at once.

When systemd gives no answer for a run, the run keeps its share until fastgate has proved that nothing started. You need do nothing, because the next waiting run proves it. `fastgate queue` names such a run and the command that settles it now. When that cancel fails with FG8015, try it again later.

The queue keeps one small file for each run that ended, in `~/.fastgate/queue/v5/retired/`. With it `fastgate db gc` proves that a run which crashed is gone. From 0.8.0 fastgate keeps them for a week and no more than the newest 10,000, and removes the others in the background while runs start. A folder that grew large before the update shrinks with each start, so you need remove nothing by hand.

## `fastgate status`

`fastgate status` shows each target's last result in this worktree, with its start time, its filter, and how many paths changed since. Use it to see what is already proved before you run again.

`fastgate status --machine` lists the newest 100 runs of every project, and `--runs N` lists N, up to 10,000. The live view's Runs page lists every kept run of the range and project it shows. It reads them from the store in windows of about 200 around the rows on the screen, so a long list costs no more than a short one, and a key press never waits for the store. Its sorts and finds go over every run, not only the window. `[retention] listed-runs` in the global config, from 100 to 10,000 and 1,000 by default, sets how many of the newest runs each document carries for the other pages, such as Now and Disk, and for the Runs page until its first window comes. The store keeps every run of its newest 92 days that have runs, whatever these numbers are.

`fastgate status --machine --disk` also measures each worktree's build folders. A part that could not be read says `unknown` and why, never 0.

`fastgate status --machine --json --activity <days>` (1, 7, 30, or `all` for every kept day) also adds up the kept commands of those days and as many before: runs, tests, time, processor and memory by hour, day, who started them and project, the numbers of the live view's Activity page (called Analytics before 0.7.1). Ask for it only when you need it, because on a busy store it is megabytes.
