# Changelog

## Unreleased

- Rustfmt keeps its pass when you add an unrelated note or an ignored build output. It needs a new pass the first time you run this version.
- When a check runs again, the run and `fastgate why` can name the first changed file and how many others changed, or show which tool moved or changed in place. The JSON adds optional `cache.changed_files` and `cache.changed_tool` fields.
- FG6031 now says “the memory guard does not run here”. With `FASTGATE_GUARD=off` and swap disabled, the warning no longer suggests the guard had to start.
- On a fresh CI machine, `fastgate run` omits the line about unread vulnerability lists when the project has no `vulnerabilities` section. The JSON verdict remains `unknown`. Old lists still get a warning.

## 0.12.2

- **A run uses the free threads from its first minute.** A first run with a database or another service stayed on few threads, because each further thread was paid with the 4 GiB of the start, whatever its tests used. Now its real use decides. In a trial beside other runs such a run had 28 threads after 8.5 seconds, where 0.12.1 stayed on 6. It also promises less memory, so a second run beside it starts sooner.
- **Lint gets the free threads too.** Clippy kept the few compiler jobs of its start, and an idle run beside it took threads away. On Linux it now gets more jobs while it runs.
- A whole run says how many of its threads it used, now that lint, type checks and the project's own checks count their core time. `fastgate improve` names a run that had few threads for long, and what the queue saw then.
- **A second `fastgate run --delta HEAD` over the same changes starts nothing.** A format check, and a lint by Ruff or Oxlint, looks at the changed files alone there and kept no pass of that, so it ran each time. Every check without `reads` ran again with it, because such a check answers from its pass only when nothing else has to run.
- A project without any test no longer repeats its checks without `reads` when nothing changed.
- **`checks.path.remove` names folders of `PATH` that a project's checks never get.** An extra folder with a program in it runs every check again, to be safe. With the folder in this list, shells with and without it share their passes. `fastgate improve` names a folder whose coming and going ran checks again, with the time it cost.
- A lint that passes with warnings no longer counts as failed in the log and in `fastgate why`. It still runs each time, so that its warnings show again.
- A clean Clippy no longer turns red when fastgate runs inside `make -j`. Cargo warns there that it ignores `-j`, and the check took that warning as a failure.
- **One RAM cache with one limit** for Rust builds and for the build folders of a project's own steps, on Linux. `ram.budget` and `ram.empty-after` stay as they are and count for both. A recipe names the variable of its build folder in `ram-folder.variable`. A step that doesn't fit runs on the disk.
- Command JSON has `schema_version: 2`: `ram_builds` became `ram_cache` in `run` and `doctor`, and `ram_build_bytes` became `ram_cache.occupied_bytes` in `status`. `steps[].cpu_ms` says how much core time a step took.
- `fastgate queue why` always gives a reason, also when the free disk space could not be read.

## 0.12.1

- **A run says when it uses an older fastgate than the installed one,** in one line at its end and as `newer_fastgate` in `--json`: `this run uses fastgate 0.10.9, but 0.10.13 is installed`, with the file of the newer one. An agent's shell that is older than an update, or a project that brings its own version, used an old fastgate and nobody saw it. Nothing else changes, also not the exit code. `fastgate queue` and the live view name the version of each run that is older than their own.
- `fastgate why` names the other checks whose packages shared the Rust build that made a pass. `fastgate improve` points out tests that may rely on features those packages enabled, with a Cargo command to try alone and a suggested manifest change.
- **With `ram.budget` set, a checkout's own build folder keeps the project's compiled Rust libraries in RAM too,** on Linux. Several edits then share one write to the disk. In three edits of a large workspace fastgate's builds wrote 20 % less for 1.5 % more time. `ram-test-programs: true` in `.fastgate/languages/rust.yaml` adds the test programs, for projects whose tests don't look for files beside their own program.
- Saving RAM builds to the disk writes less: several edits of the same code count as one build when fastgate decides what is worth saving.
- **The last check of a run gives its idle threads back.** A single check that is left at the end, such as one of the project's own commands, kept the run's whole share until it ended. Now other runs get the threads it doesn't use.

## 0.12.0

- **One command checks everything: `fastgate run`.** It checks lint and format, types, tests, and then the project's own checks, in this order and under one share of the machine. A check whose inputs did not change answers from its last pass, so the whole project is cheap to ask for. Until now a bare `fastgate run` took tests alone.
- **`fastgate gate`, `fastgate lint` and `fastgate typecheck` are gone.** They check nothing, exit 2 (FG1039) and name the same call in its new form, so a CI file that still has one turns red and says what to write:

  | Old | New |
  |---|---|
  | `fastgate gate` | `fastgate run --delta HEAD` |
  | `fastgate gate --delta main` | `fastgate run --delta main` |
  | `fastgate gate --all` | `fastgate run` |
  | `fastgate lint --changed main` | `fastgate run --only lint --delta main` |
  | `fastgate typecheck` | `fastgate run --only types --delta HEAD` |
  | `fastgate lint api.lint` | `fastgate run api.lint` |

- `--delta <ref>` narrows a run to what the changes since `<ref>` reach. `--changed <ref>` stays as another name for it. When nothing changed, the run exits 0 and says so. Until now `fastgate run --changed` exited 3 there (FG6026).
- `--only lint,types,tests,checks` takes some kinds of check, also in `fastgate plan`, where it replaces `--rung`.
- **Every check has a name that `fastgate run` takes**, also lint and type checks: `fastgate run api.lint`. The name of a boundary takes all of its checks, and no longer its tests alone. `--filter` and `--case` select tests.
- **A narrowed run says what it left out**, in its last line, such as `not checked: every check but api.unit`, and in `narrowed` of `--json`. So nobody takes it for a full pass.
- **`--json` has one shape for every run.** `targets` lists every check with its `kind`, lint and type checks too, and `kinds` says what each kind came to. The `rungs` of a gate and the `units` of `lint` and `typecheck` are gone, and a finding of a linter stands in `failures` like a failed test.
- `--headless`, `--events`, `--agent`, `--log`, `--why` and `--max-output` work for every run. `--write-cap` counts the writes of tests alone, and a run that checks more refuses it.
- **A full run waits while another run uses its checkout,** and says so. `gate` exited 3 there (FG8011), so two agents in one checkout got in each other's way.
- A bare `fastgate run` inside another run or inside `fastgate queue exec` is refused (FG8011), as `fastgate gate` was. Write `fastgate run --only tests` there, which is what a bare run did until now.
- `--worktree <name>` takes the place of `gate --git`. It works on every command, and finds a worktree by its branch or its folder.
- `fastgate run` takes checks with `when: change` too. The value means the same as `always` now.
- `fastgate merge --json` holds the run that checked the merged commit under `run`, and that stage is called `run` too. Both were called `gate`.
- Earlier runs of `gate`, `lint` and `typecheck` stay in the history under the names that they had.
- **Runs hand threads to each other while they work, on Linux.** A run that starts beside a large but idle one takes the idle threads right away, and a run that has many gives some back as its tests and compiler jobs end, so a new one doesn't wait for its end. `fastgate queue` and the page Now say how many went back and who can use them.
- A later stage of `fastgate run` can take back threads an earlier stage gave to another run. A check that sets its worker count once takes what is free when it starts.
- **Cargo and GNU Make under `fastgate queue exec` get more or fewer jobs while they build,** when you give a range such as `--threads 1-32`. Until now a build that started on one thread stayed there. A command with its own number of jobs keeps it. Cargo gives a job back only when it has nothing ready to start.
- **fastgate says at the end of a run when the problem was its own,** and whether that was reported already: a crash, a stop for memory while the computer had room, a wait beside nobody, few threads, its own slow steps, or a slower run after an update. `ask-to-report: false` turns the line off. Nothing goes out without a yes.
- `fastgate queue why` and the page Now name who holds the memory, how much a waiting run can use again and what keeps a smaller start back. The same numbers are in `--json`.
- **A run that checks everything uses all its threads for Rust tests,** as a run of the tests alone does. `fastgate gate` counted 1.5 GiB for each test, so it left threads idle, and with little memory it refused tests that `fastgate run` passed.
- **In CI, fastgate uses all threads and all memory by default,** but for 1.5 GiB that stay available. What you set yourself still counts.
- **A changed reserve counts at once,** for the queue and for the runs that go on. Work that has begun keeps its memory limit.
- Settings and `fastgate setup` offer the whole computer, for threads, for memory and for Rust builds in RAM. The bar shows the recommended maximum and the real one. `fastgate doctor` says when the memory disk is smaller than what you set, and how to enlarge it.
- `fastgate queue` keeps the thread budget and the sum of all run limits apart. Runs can share idle threads, so the sum can be larger, and the queue says by how much.
- **A run is no longer stopped for memory (FG8024) because of one program inside it with a small limit of its own,** such as a database in a container or a scope. It had room itself, and so had the computer. Now a run ends for memory pressure only at its own limit, or when the computer is short.
- **FG6038 names the recipe that changed a file while a check ran,** and says to wait for it when the check reads the file. It told you to declare the file as the check's own, which is wrong there.
- A check that fastgate runs again to compare it with its stored pass is compared also while another run of a part of that check goes on. Until now it ran and wasn't compared.
- **`ram.budget: 0GiB` releases only the idle builds of its own fastgate folder.** One run with that setting switched off the saving of every other project's RAM builds at shutdown.
- After a pause `fastgate queue` says `busy unknown` until it has measured, and `null` in `--json`. It said 0.0 busy.
- **On Windows the format check of a Rust project works again.** Since 0.10.9 fastgate couldn't read rustfmt's answer there, so the check ended with exit 3 (FG9004).

## 0.11.0

- **On Linux, a run with a database or another service gets more threads while it goes on.** It starts carefully, measures what its Rust tests really use, and takes more as long as the memory is there. Until now a guess at the start held it back for the whole run: on a computer with 16 threads some ran on 3.
- The next run of the same checks starts with the threads that the last one reached.
- A run that needs a shared service no longer waits for a few missing MB. It starts with less when its service and one useful test process fit.
- **Memory of a service that stays on between runs is counted once.** What it used stood in its reservation and was missing from the free memory too, so the next run could wait although nothing else ran ([#1](https://github.com/sidhanthapoddar99/fastgate/issues/1)).
- `fastgate queue` and the live view say what set the number of threads at the start. When the memory needed and the memory free round to the same number, the wait says how much is missing.
- **The share of busy threads is right now.** It counts the threads that a run had at each moment, and not those of its start. Earlier runs are counted again the same way. A run that does not say how its threads changed shows no share.
- **`fastgate gate --no-fail-fast` shows every failure at once.** A red test no longer stops the others, and a red lint or type check no longer leaves the tests out. The gate still exits 1.
- `--json` has `threads_used` and `threads_allowed`, and `fastgate queue --json` has `threads_max` and the numbers of the start.
- The page Runs of a project shows what runs and waits now, in a box of its own on top.
- The skill says it plainly: put all checks and all filters into one command, and let fastgate divide the threads. Give a database container no second, smaller limit of its own.
- **You choose how much RAM Rust builds may use.** `fastgate setup` and Settings in `fastgate tui` offer every size on every Linux computer. Until now they hid the choice on small computers and ended at half the memory disk. fastgate still recommends a size, and above it only warns.
- **The live view and `fastgate queue` show what a run may use and what it does use:** the most threads it may ever have, how many it has now, how many are busy, which share of them was used, and what holds it back. `--json` has the same numbers as `thread_use` and `memory_use`, for each run and for the computer.
- **More Rust builds go to RAM when you set `ram.budget`.** Another list of checks can make Cargo build a known crate once more, with other features below it. Such a build went to the SSD. It now takes the size of the crate's other build, and goes to RAM when it fits.
- **The skill asks you, yes or no, when fastgate itself is the problem:** shall it report this on fastgate's GitHub? Nothing goes out without a yes.
- **A report says nothing about your project.** Beside secrets, absolute paths and the names of the project, the computer and the account, `fastgate report draft` now takes out the project's own files and the names of its checks, boundaries and services. They become `<file>` and `check-1`.

## 0.10.13

- Warnings are part of `fastgate improve`. Each has an ID, and every run, gate and `fastgate doctor` shows all open ones until they are repaired or ignored.
- `fastgate improve set <ID or FG code> ignored --reason "…"` hides one. `--all`, `--json` and the live view still show it, with who, when and why. It comes back when its cost has doubled. What the project ignores stands in `.fastgate/ignored.yaml` and costs no pass.
- The live view shows warnings first, with a tag of their own, and can filter them.
- The `quiet:` switches are gone: ignore a kind by its code. The status `dropped` is now `ignored`.
- FG6930 names a Rust package that Cargo builds again after commits because it watches Git.
- FG6924 now works in every run, and says how many packages use the edited one and what each edit writes and takes.
- `targets[].rebuilt[]` in `--json` says why Cargo built; `edited_package` and `ceiling_bytes` are gone.
- A folder in `PATH` that changes no program lookup, such as an empty one, no longer makes passed checks run again. When another folder does, the reason names it: added, removed or moved. After this update each check runs once more.
- Rust builds in a folder that the project names itself can keep their incremental files in RAM when it lies inside the checkout. Builds with a `build-type` can too, if that profile is incremental.
- A build that stays on disk says what is in the way: a folder outside the checkout, a link that leaves it, or `CARGO_TARGET_DIR` in the shell.
- On a low disk, `fastgate resources gc` and the cleanup before a run still end left-over services and remove test databases. Until now the disk limit held them up too (FG8011).

## 0.10.12

- Disk shows how much your checks wrote, to the SSD and to RAM, and how much caching saved, per project, day and run. It also says how many builds used RAM, and why the others did not. `fastgate status --machine --disk --json` and `fastgate analyze` give the same numbers.
- Windows: a run no longer throws away a project's saved passes when it meets a file that another run is just removing.
- Rust doctests: a script or web page that a library brings in with `include_str!` no longer gives the warning FG4022.
- A check that was stopped because another one failed no longer loses its older passes, and `fastgate why` says that it was stopped.
- A missing container image is named, apart from a Docker that does not answer.
- The note on `docker` says what to write when a check only calls a fake one.
- The normal limit for a low disk is 5 % of the disk, and never more than 40 GiB. A value that you set counts as written.
- On a low disk, fastgate also removes build folders of an older fastgate, the one unused longest first. `fastgate cache prune` offers them too.
- A run that a low disk stops says so with FG8041: each disk once, what takes the most there, and `fastgate cache prune` when it frees something.
- `fastgate improve` names a test whose passes can never count, with the reason and what to write (FG6927).
- `fastgate improve` says when a project's Rust builds never use the RAM budget and which setting is in the way (FG6928), and proposes a budget where Rust builds write much and none is set (FG6929).
- When a check runs again although nothing changed, fastgate says what its last run noted.
- A config change during a run names the file, and the other reasons for a pass that was not kept are in plain words.
- A run that waits for memory now clears copies and services that a stopped run could not remove, and says why when it can't.
- `fastgate run` that is stopped at its memory limit runs once more by itself, as `gate` does (FG8038).
- A Rust group whose extra tests don't fit in memory stays without them, instead of being stopped again every 7 days.

## 0.10.11

- **`fastgate gate` and `fastgate merge` now work on macOS.** Gates run under the same policed hard memory budget as `fastgate run`, with no soft memory limit. A gate stopped at its budget retries once with more memory (`FG8038`), reusing rungs that already passed.
- On macOS, a run's launcher now keeps a ledger of live processes that left its session, so after a `kill -9` tracked `setsid` processes are ended before service cleanup runs. Only a program that detaches completely, such as a double-forking daemon, is not seen.
- On macOS, a run or gate that reserves memory for a kept service now polices its own memory budget to the runner's share instead of the full grant.
- `--filter <folder>` now runs every test that pytest, Vitest, Jest or Bun finds in that folder — linked files and folders, custom hooks, doctests and non-default test filenames too — instead of only the files fastgate recognizes by name. With Bun a linked folder ends the run with exit 3, because Bun reports its tests under another path.
- `fastgate run` now says when it can use only some cores or runs one test at a time in each check. `fastgate queue` shows which runs can use only some cores.
- With `--filter`, a pytest check that starts its own workers (pytest-xdist) now starts at most one per selected file or test, and each worker loads only the chosen files. A run with a single test check asks the queue for no more threads than that check had tests in its last full runs. `fastgate analyze` no longer shows 0ms to build and 0ms to test when both times are unknown. `fastgate improve` no longer suggests splitting a check when filtered runs account for most of the time it kept the run waiting.
- On Linux and macOS, fastgate warns about large Cargo build folders and trims older copies of your crates above 40 GiB per folder. Set `retention.checkout-builds` in the home config to change the limit. Use `0` or `never` to turn it off.
- macOS now cleans old incremental builds too. `fastgate cache prune --apply` cleans build folders there and says that it skipped saved results and traces.
- **Many checks at once no longer flood each other's file watch.** On Linux, a run with more than one check now lists ignored folders once and shares that listing with every check, and each check splits its watches across two kernel event queues. When the kernel's event queue still overflows, FG2051 names `fs.inotify.max_queued_events`.
- **A filter that no check can take stops the run at once** (FG6030). A check that runs as one command takes a `--filter` only when it fits the check's name. When none of the chosen checks could take it, fastgate still waited in the queue and ran their recipes first. And when only some can take it, the recipes of the others no longer run.
- **An edit during `fastgate run` stops only the check it belongs to** (FG9013). Changing one check's settings, Rust packages or selection while it waits stops that check alone instead of aborting the rest of the run, and edits that select new checks warn once with their names instead of refusing later workers.
- **`fastgate gate` is no longer green when an edit during its tests selects a check that did not run** (FG9013). It now stops with exit 3 and names both the changed file and the unrun check.
- **A waiting type check no longer stops for ignored files that `tsc` doesn't read** (FG9013), such as a JSON log that a test writes. In Cargo's build folder they don't stop a running one either. A write to another ignored folder while `tsc` runs still does, and the message names the file. A file that `tsc` reads always counts, ignored or not.
- A Rust test run no longer stores a pass when the compiler changed and changed back during that run and Cargo was slow to say which one it used. This was rare and needed a busy computer.
- **RAM build reports now say how many crate builds actually ran in RAM.** When a run gets a RAM folder, `fastgate run --json` includes `ram_builds.units` and `ram_builds.units_in_ram`, and `build_placement_reason` names the top reasons when some crate builds fell back to disk. When zero crate builds and zero outputs used RAM, `build_placement` reports `disk` (or `lane`) instead of `ram`.
- **A service starts with room to grow.** On Linux, a local service with `cleanup` and a `name` request may use a quarter of the machine's memory, at least 3 GiB and at most 6 GiB. Before, every service was ended at 3 GiB until fastgate had seen that happen once. The queue still reserves 3 GiB for it, so as many runs start as before, and it counts what a service uses beyond that. A `container-memory` in the home file works as before.

## 0.10.10

- **Services now work on macOS**, such as a test database in Docker. A config that works on Linux works there unchanged: the service stays on between runs, each test gets its own copy with `refresh: each-test`, and `cleanup` ends it. Before, only a program with `background: true` worked.
  - After a crash or `kill -9`, the next command that needs a service, or `fastgate resources gc`, ends what that run left running and then runs the open `cleanup`. It never does so while a command of the killed run can still use the service. One case is not seen: a program that a test started in a session of its own and left behind.
  - Still refused on macOS: a `background: true` program that has a `refresh` with a `cleanup`, and `fastgate gate` as soon as it has a check to run (FG8011). Use `fastgate lint`, `typecheck` and `run` there.
- `fastgate resources gc` now exits 3 and says why when it can't tell whether a killed run has ended. Before, it could say "no abandoned external resources" while a service of that run stayed on.
- On macOS, stopping a run could fail with "process group …: No such process" when that group had ended already. This is fixed.
- **Services reserve what they really use.** Every service used to reserve 3 GiB or more, however little it needed, and a run's own builds and tests got only the rest of its memory. That stopped runs far below what they were given. fastgate now measures local Docker services. After 10 runs that used a service, it reserves the highest use of the last 7 days on which the service ran, plus a quarter, and at least 256 MiB. The hard limit of the service stays as it was, and so does a number you set yourself.
- A run with services starts only as many threads as its own share of the memory can feed.
- A run stopped for memory (`FG8024`) now names the limit it hit, what the run was given, and how much of that was for its services. A waiting run shows both parts too, and the report keeps what each check used up to the stop.
- **An ended run gives its memory back**, even when a copy of its database can't be removed. The message now shows why the removal failed, and `fastgate queue why` names `fastgate resources gc`.
- **Rust builds use the RAM cache far more often.** A build goes to RAM once fastgate knows its size. Gates never saved that size, and it counted only for exactly the same number of compiler jobs. Both now work.
- **The RAM cache empties itself.** `ram.empty-after`, 4 hours by default, says how long a checkout may go without a Rust build before its files leave the RAM. A run that waits for memory gets the RAM of idle builds at once. `fastgate cache clear-ram` and the button "Clear cache" in the live view do it by hand. A running build is never touched, and what took a minute or more to compile is saved to the disk first.
- `fastgate drift` checks the whole project from any folder in it.
- **`fastgate vulnerabilities`, every run and every gate now check the steps that your GitHub workflows and actions take from others**, against the public list of known vulnerabilities. A finding names the file and the version to write. The version comes from the `uses:` line, and GitHub's `actions.lock` adds the steps that a step takes in itself. The list is 0.1 MB and comes with the others.
  - With `fail-on`, the first gate after the update exits 3 until that list is here. `fastgate vulnerabilities refresh` fetches it, so a CI that has this step needs no change.
  - A tag such as `@v4` stands for every 4.x. When all of them are affected, that is a finding. When only some are, or for a branch such as `@main`, fastgate names the step as "not known", and that never stops a gate.
- `fastgate vulnerabilities` counts what it did not look at under "Not checked", such as "11 images" and "2 copied libraries". It stops no gate. The skill shows how to check an image with Grype when you ask for it.

## 0.10.9

- **Lint, format and type checks now name the files a tool skipped**, even when a saved pass answers. If the tool didn't say which files it read, fastgate says so and keeps the pass.
- The suggestion "Investigate the slowdown" (`FG6914`) is gone. Most of the checks it named did no more work than before, their runs only took longer on the clock. fastgate forgets a saved suggestion of a kind that it no longer makes. Run `fastgate analyze` to see what got slower.
- A run with one Rust target now retries after a brief write failure so its tests can use the extra threads and memory the run was granted.
- The skill names the tools that find dead code in Rust, TypeScript, Python and Go, and copied code in any of them, and says how each joins the gate.

## 0.10.8

- `fastgate inspect` checks the rules you write in `.fastgate/rules/*.yaml`, such as requiring `./clippy.toml` beside every matching `Cargo.toml`. Use `fastgate inspect --rules <path>` to see which rules apply before editing a file.
- Each rule reports how many places it checked. Violations give hints unless you set `level: fail`. A rule that matches nothing always fails inspection and the gate.
- `fastgate secrets` checks your change for leaked keys with Betterleaks 2, including commit messages, merged branches and keys removed in a later commit. By default, the check finds keys with a shape of their own, not passwords. A match without a whole key in it, such as a placeholder or a certificate, counts as less certain, and the answer still names its place. The check shows where a key appeared and what to do, without printing the key. Set `secrets: { level: hint }` for a line in the gate or `level: fail` to stop the gate on a finding or an incomplete check.
- A standalone `fastgate lint` stops far less often with FG9013 while tests write beside it. A queued linter checks the latest contents of ignored files it selects. If a folder changed but its entries look the same, an eligible read-only check tries once more. A standalone `fastgate typecheck` can still stop when tests rewrite an ignored file in the project. Run it again after the tests.
- **Extra Rust tests no longer stop a run for memory again and again.** With 4 threads and 8 GiB, one extra test of 1.9 GiB was enough to stop a suite that fits without it. fastgate then halved the threads and still started extra tests. Now the next run leaves out the extra tests of these groups and keeps its threads. The threads are halved only when that is stopped too. A gate repeats without extra tests by itself.
- When fastgate can't save that a Rust group has to run without extra tests, the run keeps its result and the warning says so.
- When many Rust tests end at the same moment, fastgate now fills their places again at once. Before, a look at the cores in that moment could forget how many tests had run well, and the number grew back by one every 250 ms.
- A gate reserves again when the memory of a shared service changed while it waited. Its worker used to stop with "unfunded prepared service".
- `fastgate why` names the container image or Git state that changed. FG6925 no longer counts a new commit as a toolchain change.

## 0.10.7

- **A green Rust suite no longer turns red because fastgate ran too many tests at once.** While cores are idle, fastgate starts more Rust tests than the run has threads. When the tests share something with a limit, such as the connections of a database, a range of ports or a lock file, some could fail that pass with `cargo test`. This was so since 0.7.1, on Linux.
  - A test that fails or reaches its time limit beside extra tests now runs once more without them. If it fails again, it is red.
  - If it passes, the same `run` or `gate` runs the group once more without extra tests, and only that counts. The warning FG6016 names the tests and what to set.
  - The group then runs without extra tests for 7 days, or until its settings change. `fastgate why <check>` says until when.
  - Extra tests stay, because they save up to 44 % where tests wait a lot. A suite that passes runs as before.
- Native checks read coloured tool output in CI without treating colour codes as part of a filename.
- A standalone `fastgate typecheck` reports the missing project file even when `init` left that check out of the gate.
- The Rust doctest scan no longer warns about indented data in ordinary strings without file macros. It still tracks reads in examples that start with three minus signs.
- FG9004 names the unexpected file or shows a short, escaped excerpt of the line a tool reported.
- A finding on another file in the project fails the check and names the file, even when the tool looked beyond its batch. It earns no pass. An unverified path still gives FG9004.
- `fastgate init` puts one space before a YAML comment and wraps long lists so the default formatters leave them alone.
- When an automatic check needs a project file, fastgate reports the missing file and leaves the code unchecked. For example, tsc and Bun need a `tsconfig.json` at the boundary root or above it. Explicit type checks still run.
- `fastgate analyze code` ranks large files that change often in any Git checkout, even before `fastgate init`. It shows weekly growth for code and tests and pairs of files in different packages that often change together. With a fastgate config and at least five recorded runs after edits confined to a package, it also shows the usual wait for a verdict. Try `fastgate analyze code --since 90d --top 5` for a quieter project.
- The page Code quality in the live view shows the same for one project: Hard places, and with `v` the files that change together. Enter opens a file with its growth by week.
- `fastgate vulnerabilities` and the live view show what to do first. They group updates by lockfile and give you one command to run where possible. Runs and gates say how many findings an update ends. `fastgate vulnerabilities --json` includes the same steps in `vulnerabilities.steps`.
- On Windows, `install.ps1` and `fastgate update` wait up to 5 s when something, such as a virus scanner, still holds the new program. Before, they gave up at once.

## 0.10.6

- `fastgate run --filter player/pack` selects just the matching test files with Bun, Jest, Vitest and pytest. A name miss can suggest a file command and still fails with FG6030.
- With pytest-xdist, each worker applies file and name filters after collection, before tests are scheduled.
- `fastgate lint` and `fastgate typecheck` accept `--agent` for a compact report. As with `run`, `--json` takes precedence.
- Run and gate estimates use the five newest complete checks with the same filter, so they follow a growing suite sooner. Check order and historical statistics are unchanged.
- After a killed run, `fastgate resources gc` and a run with services no longer stop with FG8011 "systemd reports another owner" for a slice of fastgate's own that ends at that moment. A slice that belongs to somebody else is still refused.
- Run and gate help no longer advertise a pytest preload variable that had no effect.

## 0.10.5

- `fastgate improve` and the live view group repeated misses by project, input category and first variable. FG6925 names the three costliest checks. Groups below 30 seconds of check time appear only in JSON. Each `misses` row keeps its check and adds `group_checks`, `group_misses` and `group_check_ms`.
- FG6923 shows green and red writes for the same test group together. JSON keeps the two outcomes separate.
- **The live view starts with your projects.** Runs, Errors, Speed, Disk, Activity, Analytics, Improve and Vulnerable each open with one row per project, the one with the most to look at first. The numbers are those of the last 7 days, and on Vulnerable what the lists say now. Enter or a click opens a project, which then has the whole width. Esc, Backspace, `‹ Projects` or the page's own key goes back.
  - Activity and Analytics have `All projects` as their first row, for the numbers of all of them together.
  - With only one project, a page opens in it. A finding, a cause or a run that you open from another page goes straight into its project.
  - `/` finds a project in the list and a row inside a project. The key `p` for choosing a project is gone. It is still there for the projects of an export.
- **A new page Recent (key 2)** has the runs that go on and the newest that ended, of every project. The pages after it move up by one: Runs 3, Errors 4, Speed 5, Disk 6, Activity 7, Improve 8 and In force 9. Global has no key any more.
- **Now has no filters.** It shows the runs, the line and their details.
- **The live view says `Full runs` or `All runs`**, with how many are left out, where it said "narrowed".
- Disk shows inside a project what each worktree and each check wrote. Both lists add up to the project.
- In a window of 80 by 24 the lists have more rows, and no title of a key number is cut.
- Activity and the runs of one project open faster when the history is long.

## 0.10.4

- `fastgate improve` and its page in the live view now also name what the tests themselves cost, over the last seven days. Each suggestion shows only when it was measured and came back:
  - FG6923: a group of tests that writes a lot in its runs, such as a fixture copied for each case or a dump on each failure. Green and red runs count apart.
  - FG6924: edits in one Rust package that build the same test programs again. The sizes are an upper limit, and not measured disk writes.
  - FG6925: a check that ran again only because a variable, a tool, the toolchain or a setting changed. It says where to look, and never to hide one that can change the result.
  - FG6926: tests that ran again only because a recipe changed files that they never opened, with the `reads` line to try.
- `fastgate improve --json` has them in `writes`, `rebuilds`, `misses` and `changes`. `fastgate run --json` has the test programs that a Rust run built, with their sizes, in `targets[].rebuilt`.
- A check that never reuses its pass, and one that is red and green at the same commit, now come with what to do.
- The skill has a new page on writing tests that can keep their pass, write little and build little.

## 0.10.3

Changed

- On Linux, repeated Rust test builds can write less to the SSD by keeping the compiler’s work in RAM. The cache is off by default. If you have at least 8 GiB to spare, start with `ram.budget` set to `8GiB`. Compilers get room first. Linked worktrees can use spare room for libraries and test programs.
  - When the cache fills, fastgate frees space immediately from idle worktrees that need no save, oldest first. If a single worktree needs more room, fastgate makes space for the next edit by releasing files from packages this run has left untouched. It saves changed compiler files only when a package has accumulated at least a minute of compiler time since its disk copy. The first edit after returning to an older worktree can take longer while Cargo rebuilds what was discarded.
  - Saving files and compressing test programs take CPU time. Compilers keep going on disk while a save runs and can still read their latest work in RAM. If the memory disk fills mid-build, only that compiler retries on disk.
  - At logout or shutdown, fastgate can spend up to 30 seconds saving work through systemd. After a restart, Cargo reuses what was saved. After a crash or an interrupted save, it rebuilds anything missing.
  - `fastgate run --json` reports how many bytes of libraries and programs went into RAM and how many were written back to disk.

- When memory would hold back another measured test suite, fastgate can divide the available memory and threads at the start. If a smaller grant runs out of memory, the suite can retry once with the amount available to it alone. FG8038 reports the retry.

- A filtered run can wait up to 10 seconds for more threads when earlier timings show it would finish sooner. This helps tools such as Go and Vitest that keep the width they start with. A new filter still starts on the first available offer.

Fixed

- On Linux, a build can report writes even when its worker runs several commands at once. A split check totals the writes of its parts when every part that ran has a compatible count.
- In a memory-limited Linux slice, the queue now counts clean inactive file cache as available. If a run still needs room, it can release idle RAM builds and checks the slice again before granting memory.
- Rust tests, doctests, Clippy and type checks now select the workspace crate when a dependency has the same name and version.
- If another build replaces a Rust test program before a listing or a case starts, FG6051 names up to five affected starts, counts the rest and asks you to rerun. The exit code still reflects the tests that ran.
- When Jest reports every file and warns that it cannot exit, fastgate gives it three more seconds, then asks it to exit with its own result. FG6050 lists the resources still active. A failed test or coverage check stays red.

## 0.10.0

Changed

- On Linux, `ram.budget` now keeps only Rust incremental files in memory, for test builds in a checkout's own folder and in the build lanes that linked worktrees share. Each worktree reads and writes only its own files. The first build stays on disk. After a restart the compiler can reuse that copy. The queue keeps the same job and test counts and uses only spare room above the measured build peak and a 25% margin. Test programs, including failed ones, stay on disk. The setting remains off by default.
- Cargo can compile more jobs at once when at least 15 GiB remains for compilation. The run keeps the same memory limit.
- On Linux, fastgate checks large temporary folders less often when counting their files is expensive. A run can exceed the temporary space limit by more between checks. Its memory limit still applies.
- Disk shows the largest project first, how much space is left and when a cleanup preview can help. The same figures are available in `fastgate status --machine --disk --json`.
- A lone run can finish its CPU check up to 169 ms sooner when the first part of the wait completes a full sample and outside work fits in the reserve.

Fixed

- Rust groups can select a package by name and version, such as `app@0.1.0` or `app@0.1`, across workspace roots. FG2069 no longer says that the selected package was left out.
- Rust integration tests that build the same package with different features now launch their own helper binaries. A later build could replace a program and turn a failure into a pass. The daily cleanup removes marked helper folders after seven days without a build that uses them.
- A queue deadline that interrupts a read of the computer’s limits now reports the expired wait (FG8011). A cleanup can take a shared build folder again as soon as the previous cleanup releases it.
- A gate retry or the next run after a memory stop or Ctrl-C can reuse checks that finished while another check still used the same service. Fastgate verifies the service cleanup and the inputs first. `fastgate resources status` explains how long it keeps a service for reuse.
- Fastgate no longer tells Jest to accept an empty run when a test file is present, correcting a false green in 0.9.9. Vitest and Bun follow the same rule. If the tool fails to discover any tests, the report names a file to check.
- A fresh project with a plain Vitest, Jest or Bun test script now gets its native test group before the first test exists. A whole pytest or web group can report `no test here yet`. The first failing test turns the gate red without a second `fastgate init`.
- When files or settings change while `fastgate run` waits, it chooses checks again before starting. It keeps its place if the same grant covers the new work. `fastgate why --run` explains the new selection.

## 0.9.9

Changed

- CTest programs with similar durations can share a random recheck when they fit side by side. Each pass keeps its one-in-a-hundred chance. Slow rechecks interrupt fewer small edits.
- On Linux, shared Rust build lanes now remove Cargo units after five later days of compiling without using them. Units Cargo finds fresh stay in use. Switching back to an older compiler or set of packages can require a rebuild.
- Rust tests in a linked worktree can now reuse a pass from the main checkout or another named branch at the same commit. Cargo still checks the scripts in the receiving lane. A cold lane that needs other packages builds normally.
- On Linux a fresh linked worktree can reuse a whole Rust test pass when only Git watch paths differ. Cargo checks the build scripts in this worktree first. If their directives or generated files differ, fastgate builds and tests normally.
- On Linux, C and C++ tests can reuse a pass in another worktree when CMake only checked whether a file or folder was readable. Reading the file still makes its contents count.
- Removed `--cache-shadow` and its per-target `shadow` report. Use `--no-cache` for a fresh run. Automatic sampling still checks stored passes.
- JSON consumers must switch from `fast_gate`, `fast_gate_cpu` and `fast_gate_memory` to `fastgate`, `fastgate_cpu` and `fastgate_memory`. The old names are gone.
- A project without tests can pass `fastgate gate` and `fastgate run`. Both say "no test here yet". A missed filter, a skipped suite or a missing report still fails. A new Rust crate keeps its test group so the first test runs automatically.

Fixed

- A pytest group that starts on one thread can now give waiting files to another worker when a second thread comes free. Tests within each file keep their order.
- On Linux the queue now counts busy time on the CPUs a run can use. Two runs on separate CPU sets can use their cores together. Runs that share a limited set no longer get its full width twice.
- A run and gate now remember project modules reported by pytest, Vitest and Jest, including inputs outside declared boundaries. Editing a Markdown example collected by pytest also brings its group back. Keep declaring cross-boundary imports for a first run on a new machine.
- Ctrl-C ends a merge lock wait promptly. A stopped recipe gets a chance to clean up before the run ends. On Unix a timed-out tool probe also stops descendants in its process group.
- A CMake build can still start fastgate after its executable was replaced on Linux. During an update an older launcher leaves an unfamiliar memory retirement state to the newer launcher.
- A single recipe input edit can now explain why a Rust group spans packages. A failed check warns when an existing input changed or disappeared. Files created during the run no longer trigger that warning. A service killed for memory appears once with the checks it affected.
- Rust lists a test excluded by every group's name filters. A restricted Vitest group warns when an imported include prevents a coverage check.
- Build size reports find nested Cargo workspaces. Core time reports flag external containers only when a run used a service whose commands name a container engine. Rust iterator calls to `skip` no longer look like disabled tests.
- `fastgate improve` names checks with conflicting results even when they cost less than one percent of run time. It compares clean worktrees at the same commit and lists the failed case below the title. A failure can also name a previous pass of that case on the same recorded inputs.
- Rust test discovery and individual cases now run through Cargo's configured target runner. A runner that changes a result can no longer be skipped.
- On Linux, a check that needed a file watch stores no pass if the watch failed, exhausted the account's watches or lost events. A later change to an ignored input could previously leave it green.
- An early worker refusal could leave old input after its report and hide the reason for stopping behind FG8011. An unreadable report now names the check.
- A new worktree can start Go packages that need a fresh run alongside packages that Go can answer from its cache. It learns when to try this from another worktree and checks the current package list before splitting the work.
- Lint checks files compiled only on macOS or Windows in fastgate's own workspace.
- Ruff, mypy and oxlint reports can include new JSON fields. A missing required field still stops the check. Settings for other tools in `setup.cfg` no longer count as mypy settings.
- A symbolic link in a checked folder no longer stops lint before the tool runs. Fastgate watches linked files and leaves a pass unsaved when it cannot account for a file the tool read.
- A run can start with fewer threads and less memory when checks have to wait for earlier checks. It asks for more when those checks can start. A build waiting for another build in the same folder no longer makes a running check ask for more threads.

## 0.9.8

Changed

- On a first Rust run, doctests can start alongside native tests on one thread using the run’s own memory. If the native tests finish first or another Rust check needs to build, fastgate stops that attempt and runs the doctests again with all available threads after the native tests. Cold builds that need extra libraries wait for all threads. Later runs use measured times to decide.
- On a repeat Go run, packages that must run fresh can start alongside packages that Go can answer from its cache. Both commands share the check's threads.
- When recipes and checks run side by side, ready recipes ask for their highest measured average core use with the same settings, rounded up. Parallel checks can use the rest. Without a measurement, recipes still get up to half the threads.
- A recent edit to one generated file no longer makes fastgate read every settled output of its recipe again.
- `fastgate why api.lint --changed HEAD` shows which file selected a lint, format or type check. Its last cache decision still appears separately.
- When Cargo cannot supply the dependency graph offline, FG4028 explains why a Rust group keeps its full package list.
- When none of a Rust group's packages supports doctests, FG6013 suggests removing the doctest group.
- After at least five seconds waiting for a build folder or the queue, `fastgate run`, `fastgate gate` and `run.log` show the wait and its reason, such as `waited 1m35s for memory`.

Fixed

- On Unix, when a recipe changes whether a generated file can run, checks that use it run again even if its contents stayed the same. Other permission changes alone keep their passes.
- Editing a local plugin that pytest loads through `pytest_plugins` or `-p` brings the tests back after fastgate has seen it load. Before, an edit outside the boundary could leave the tests green.
- JUnit reports from `node --test` can mix top-level tests with named suites. A top-level test used to stop the run even when it passed.

## 0.9.7

Changed

- A run alone in the queue can start up to a quarter of a second sooner when other programs fit in the CPU reserve.
- Before it asks the queue, a gate checks the saved passes of custom lint, format, typecheck and check commands together. It still reads their inputs a second time before reusing a pass.
- When only part of a gate needs to run, the worker can confirm saved command passes together after its queue wait. A command that runs makes later checks look again.

Fixed

- On Linux, a custom check with 4 GiB of memory can now build up to 2 GiB of test programs in `TMPDIR`. A Go benchmark could stop at 1 GiB with exit 3.
- `fastgate check --reads` can finish when a check removes and rebuilds a folder declared in `writes`. Losing a watch outside that output still gives FG2056.
- `fastgate init` sets `min-version` to the oldest config version this release reads unchanged. When they match, `fastgate check` no longer repeats that version.

## 0.9.6

Fixed

- With Jest's `testRegex`, `fastgate init` now writes the test folders from `roots` or lets Jest find the full suite. A nested project could make `fastgate check` stop with FG2013.
- `fastgate init` turns off the automatic TypeScript check when it cannot find a `tsconfig.json` at the boundary root or above it. It explains how to add the project's own command.
- Rust groups with `programs: [doc]` no longer expect doctest reports from libraries that Cargo cannot doctest, such as a `cdylib` on its own.
- With `--no-fail-fast`, a group that selects no cases still fails with FG6013 and other groups can finish.
- A Go test that calls `chmod` on a fixture no longer makes unrelated packages run again.
- Go tests share a shorter temporary path across worktrees so Unix sockets in `t.TempDir()` have room for their names.

## 0.9.5

Changed

- **A project needs `.fastgate/fastgate.yaml`.** Without it, `run`, `check` and `plan` stop with FG2043 and exit 2. Use `fastgate init --print` to preview the files for a new project. The computer's settings live in `~/.fastgate/fastgate.yaml`.
- **A test that passes over `case-limit` stays green.** FG6011 now warns with the test name, its time and the limit. The pass can be reused. Hanging tests still stop at the same deadline. A timeout under measured overload still gives exit 3.
- `fastgate explain FG6011 --json` reports exit class `warning` and code 0. Run diagnostics use the same class for FG6011.
- Rust groups with `features` build all their declared packages together. For mapped Rust source edits, `--changed` and `gate` run the tests of just the packages the edit reaches. That includes doctests when fastgate can identify each package through its rustdoc stand-in. The log names the suites that did not run. A custom rustdoc keeps the full doctest set.
- When a recipe writes the same files with the same content as in the last verified whole pass, Rust tests can still narrow to the packages a source edit reaches. Changed or unknown output keeps the group whole.

Fixed

- On Linux, stopping a run could end a shell's child first if another process exited during cleanup. The shell now gets its turn to handle `SIGTERM` before its child.

## 0.9.4

Changed

- **The run graph always decides reuse.** Remove `run-graph` from the home file and any overrides. The value `decide` gives a warning. Other values stop the run. Version 0.9.3 was the last with a fallback.
- Checks run once to establish results without the retired failure records. A result saved before the upgrade may have been invalidated while the graph was off.
- Sharing a home with fastgate 0.9.1 or earlier is unsupported.
- If a graph log or pack denies access, fastgate puts the graph aside when it can and starts fresh. Restoring access cannot bring a failed check’s earlier pass back.
- The comparison report and `fastgate analyze graph` are gone. Use `fastgate why <check>` for a check's decision.
- **Checks that choose tests from local Git changes can reuse a pass.** For commands such as `git diff --name-only main`, `jest -o` or `nx affected`, fastgate counts the whole checkout, the current commit and branch, all local refs and the index. Remote and time-dependent Git queries and options such as `pytest --lf` still need a fresh run.
- **Status, queue, analysis, last run and the live view use the same names as the config.** Look for checks and test groups. The command flags and JSON keys stay the same.
- **Checks can reuse a pass before you commit the shared config.** A change to the settings a check uses counts at once. Uncommitted `.fastignore` rules and private boundary overrides still hold back reuse.

Added

- **FG2069 names Rust packages that no test group selects.** A package included by another boundary or a group that runs by name counts as covered.
- **Tests that fake every container command can reuse a pass.** Write `container-images: []` on the group or custom check. fastgate redirects the check's container connections to a missing socket. Local commands such as `docker compose config` still work, and a client update ends the pass. Leave the key out to keep running checks that name an engine, or list the images for real containers.

Fixed

- **Codex, Claude Code and a plain terminal now reuse each other's passes.** An agent's own folder on `PATH`, its session settings and its shell defaults, such as `GIT_EDITOR=true`, no longer make every check run again. Use `checks.variables.keep` if a check needs one of those settings.
- Native lint, format and type checks now follow `checks.variables.mode: strict`. An agent’s search folder can keep its guard on `PATH` without losing a pass when the programs the check uses stay the same.
- `fastgate why` can name changed ignored files from another worktree and distinguish changes made by a `wrap` from other toolchain changes.
- On Linux, fastgate names the temporary filesystem and stops before testing when it has no free space or inodes.
- A green gate says how many tests ran and how many answers it reused, including passes of individual test programs.
- The live view says when Rust tests wait for their build. A build lock no longer makes the tests look slow.
- FG2063 now names only files seen with the check’s current settings. Older reads still select tests across worktrees.
- Overlapping globs no longer stop lint with FG9004 when the tool lists a file twice.
- If `fastgate projects remove` stops after moving the cache, the project’s old passes are already out of use.
- On Windows, fastgate now finds a version manager's `.exe` in its own `bin` or `libexec` folder. Python packages installed from the checkout can reuse a pass across worktrees when their file URLs differ only in the checkout path.
- A Rust group with short tests can now start while another group still has long tests queued.
- When both home settings files exist, the warning tells you to keep the old file while older versions still use it.
- Edits to an installed editable Python package now reach checks that name the package in `requirements.txt` or `setup.py`, as they already did for `pyproject.toml`.
- `fastgate why` names changed recipe outputs when the run recorded them. It reports additions and removals together as a count.
- In the same run, CTest commands wait for CMake and Ninja builds in the same directory, and builds wait for CTest to finish loading its libraries.
- **`fastgate resources gc` can use a moved cleanup program with the saved service files.** If the installed program is gone, fastgate looks up its original command name on the saved search path. An explicit path stays pinned.
- **A command that builds a script's folder can no longer hide edits to the script.** With `sh "$(cat dir)/x.sh"` in a test wrapper, an edit to the chosen script now ends the pass even outside the boundary. Paths built from the script’s own folder or the Git checkout root still count just the file they name. An assignment that climbs to a parent folder adds no search path for filenames in messages.
- **Ruff must report files it cannot read.** fastgate refuses lint flags that explicitly ignore `E902`, including `--ignore E902` and per-file ignores. Otherwise an unreadable file could pass.

## 0.9.3

Fixed

- **`fastgate plan` respects exclusions in `reads`.** With `reads: ["data/**", "!data/generated/**"]`, editing a generated file no longer selects the check through that list. A later matching line can include it again.
- **A test group's `root` now guides project selection.** With no boundary root, Rust looks for the Cargo project where the group starts. Go names packages from that folder. Two groups in one boundary can run in different projects.
- **Slow cleanup no longer fills a service with used copies.** With `refresh: each-test`, copies waiting for cleanup share the space for copies made ahead. With `at-once: 40` on 64 cores, at most 80 copies live at once across all groups and runs.
- **Rust doc attributes that only assemble text no longer make an unrelated edit run the whole test group.** For example, `concat!("Needs ", stringify!($name))` reads no file. An unknown macro inside the doc attribute's `concat!` still makes every listed file in reach count.
- **Rust file macros with a known folder and ending count matching files.** With `include_str!(concat!("fixtures/", $name, ".json"))`, adding or editing a JSON file below `fixtures/` counts. The macro no longer makes an unrelated README count.
- **Rust boundaries pick a package when its manifest or a Rust source matches.** A pattern that matches only data in another package no longer adds that package to Clippy or the default test group. A pattern such as `crates/*/src/*.rs` now finds each package with a matching source.
- **Tool caches inside a recipe's copy no longer make the recipe and its tests run again.** A broad `writes: [target/view/**]` skips caches such as Vitest's `node_modules/.vite` and Vite's `node_modules/.vite-temp`. Copied sources in `src/coverage/`, Vite's `dist/.vite/manifest.json` and explicitly named outputs such as `web/node_modules/.vite/deps/**` still count.

## 0.9.2

Added

- **fastgate names the recipe that made checks run again, and the line that stops it.** `why`, the reports, `analyze reuse` and `improve` say `recipe <name>` instead of `toolchain`. On Linux they also say when no check opened any of the files that changed, how much time that cost, and which `reads:` line to try for each group. A run that lost more than 10 s this way says so at its end.
- `alone: true` on `lint`, `format`, `typecheck` and `also` entries runs that check in a tool call of its own instead of sharing one with other boundaries (for example when another crate in the same call would switch on features this crate must not see). Normal value: `false`.
- **A Rust or C test group can say which tests read a data file: `data-readers`.** An edit of such a file then runs only these tests, not the whole group. It was in 0.8.1 for Rust and was missing in 0.9.0 and 0.9.1. Each line is a glob and its readers: in Rust `<package>` or `<package> --test <name>`, in C the name of a CTest test. `[]` means only the package that holds the file, and in C no test. A file that no line names counts for all tests. A glob without a file, or a reader that is not there, stops the run (`FG4015`).
- **On Linux each C or C++ test program keeps its own pass again,** as in 0.8.1. An edit runs only the programs that come out of the build differently, or that read a changed file; inputs of build commands that generate compiled sources count through what those commands make. Tests that depend on each other, or that change their environment, still run together with their group.

Changed

- **The run graph now decides reuse by default (`run-graph: decide`).** Kept passes are still written beside it. `run-graph: beside` and `run-graph: off` in `~/.fastgate/fastgate.yaml` stay as the way back.
- **Projects already on 0.9.1 reuse their graph at once.** Tests, lint, format, type checks, and `custom` checks do not run again after the update. Only checks that 0.9.1 did not record in the graph run once more: always-run checks in a whole gate, and projects that had `run-graph: off` or came straight from 0.9.0.
- **A check runs again while another run of the same work, on the same files, is open.** Once the first run ends green, later runs reuse it.
- An edit of the computer's own `~/.fastgate/fastgate.yaml` starts no check when a project takes nothing from it, such as `run-graph`, `reserve` or `retention`. This holds since 0.9.1.
- **Every command asks the run graph when it decides.** That covers `fastgate plan`, `fastgate why`, `--cache-shadow`, lint, format, type check, `custom` checks, narrowed `reuse: whole` checks, and a whole gate's 24-hour reuse of always-run checks.

Fixed

- **Changed or removed recipe `writes` files now reach changed-only selection:** editing or deleting a file that a recipe makes (whether tracked in Git or ignored) selects the checks behind that recipe in `plan --changed`, `run --changed` and `gate`, matching what their cache keys already count.
- **Programs named inside `sh -c` and project scripts count in the pass key:** replacing a tool named at the start of a simple command (by absolute path or on `PATH`) invalidates stored passes, with each program resolved once per run. Checks whose command or script starts programs outside the built-in tool list get a new key and run once more after updating.
- **Untracked and ignored files matched by a glob in `reads` count as inputs for reused parts in a gate:** editing one while the gate runs now refuses with `FG9013` when a reader was answered by a kept pass without running (unless the check that writes it names it in `writes` or a recipe); parts that ran in the gate keep the previous rule.
- **More Git branch queries count the branch in the pass key:** `--symbolic-full-name`, `--symbolic`, `status --branch`, `status -sb`, `--decorate`, `%D`/`%d`, `name-rev`, and `describe --all` now invalidate passes when switching or detaching `HEAD` on the same commit.
- **An unchanged run of a project with many files is faster:** it no longer looks at each tracked file to find its own output, and no longer sorts all names for test settings that no check of the project has.
- **`looks` no longer counts as `reads`:** `looks` checks only existence and kind, so editing the content of a file under `looks` keeps earlier passes, adding/removing/renaming triggers the check, and naming a folder in `looks` no longer emits `FG4014`.
- **Boundary `variables: { keep, remove }` stays scoped to that boundary:** `variables.keep` and the new `variables.remove` in a boundary file apply only to that boundary's tests and `custom`, so other boundaries keep their passes when a kept or removed variable changes.
- **`FG4014` ignores `!` lines in `reads`:** negative patterns that exclude paths from a wider `reads` glob no longer warn when no tracked file matches the excluded path.
- **`fastgate why <check>` works in projects without tests:** asking about a `custom` check no longer fails with `FG4020` when the project has no default test target.
- **Concurrent .NET runs share NuGet's lock folder:** the .NET runner sets `NUGET_SCRATCH` to a user-shared folder beside the NuGet package cache unless the project or shell already set one, preventing concurrent restores from racing across per-run `TMPDIR` folders.
- **Unstructured `dotnet restore` failures show the tool's last lines:** when `dotnet restore` fails without an MSBuild error code, the diagnostic includes the trailing lines of its output.
- **Services killed for memory get more on the next start:** after a service is killed for memory, fastgate remembers the kill in the queue and gives its next start twice as much memory (capped at a quarter of the machine's memory), naming what the next start gets in the kill message.
- **`pg.sh` names `PG_DATA_SIZE` and `at-once` when `/data` is full:** when PostgreSQL's tmpfs data folder runs out of space, the template script reports the active `PG_DATA_SIZE` and points to raising `PG_DATA_SIZE` or lowering `at-once`.
- Python type checks (`mypy`, `ty`) with `except` now pass only Python source files (`.py`, `.pyi`) on the command line instead of non-Python files such as `README.md` or `uv.lock`.
- Project-file type checks (`tsc`, `bun-check`) are no longer created for a boundary whose source files are all excluded by `except`.
- Web test runners (Bun, Vitest, Jest) now run only the exact chosen files or folders instead of substring- or regex-matching copies in other folders or sibling names.
- A non-Rust data file inside another Cargo crate listed in a boundary's `paths` no longer pulls that crate into the boundary's Cargo packages, while editing the file still selects the boundary's checks.
- `fastgate check` now reports a missing `bunfig` file relative to the folder where the tests run (skipping files made by a recipe), and the skill template and docs match that path.
- `except` covering a whole Cargo package now removes that package from Clippy's lint and type check calls.
- `fastgate run <boundary>` now leaves out groups with `when: asked`, naming them in one line as `fastgate gate` does, and exits 2 naming them when every group in the boundary has `when: asked` (start them by full name or with `fastgate run --all`).
- `fastgate lint` and `fastgate typecheck` now run `custom` commands of that kind (`type: lint`, `format`, `typecheck`) alongside built-in checks instead of stopping with FG9014.
- `fastgate check` now hints when a `custom` check omits `reads` (so it never reuses a pass, unless `reuse: false` is set) and when top-level `recipes` on a boundary do not reach a `custom` check.
- `fastgate plan --explain` now accepts multiple paths and reports the checks triggered by `.fastgate/` config files and scripts instead of marking them ignored.
- **A gate that started with few cores on a busy machine takes more as other work ends**, and more memory with them, by the same rule as `fastgate run`. Runs that wait still start first. `queue`, `status` and the report show the width it reached.
- `fastgate queue exec` goes on with a warning when a boundary that it doesn't use has a config fault. `fastgate run` and `fastgate gate` still stop.
- `fastgate check` refuses a group that asks a service with `background: true` for `refresh`, and says what to write instead (`FG2013`). Before, the run ended with exit 3.
- `FG6036` names the file that changed while the run went on, and the recipe, check or service that writes it. It names files outside the project too, but never a secret one.
- A run with `--events` that is stopped with Ctrl-C has 5 s instead of 0.5 s to write its last line, so a busy machine no longer loses it.
- `fastgate check --reads` says so when the run gave no report, and shows that run's own errors.
- A narrowed run of a check with `reuse: whole` now finds an earlier green of the whole check. It still keeps no pass for a part.
- `fastgate why --changed` gives the same answer as `fastgate plan --changed` for checks with services.
- A process that is killed while old passes are taken back, for example on a full disk, can no longer leave an old green behind.

## 0.9.1

Added

- **Windows PowerShell installer (`install.ps1`):** one line installs fastgate on Windows x86_64 and arm64 in PowerShell 5.1 or 7 without Git Bash, verifies `SHA256SUMS`, takes `-Version` and `-To`, shows how to add the folder to `PATH`, and leaves an existing program untouched on any failure.
- **`fastgate update` replaces itself on Windows:** the running program is put aside first, rolled back if the swap fails, and cleared on the next start of fastgate.
- **mise support and guard:** projects can pin fastgate releases in `mise.toml` with `"github:sidhanthapoddar99/fastgate" = "<version>"`. When mise installed fastgate, `fastgate update` refuses to replace it (FG1031) and points to `mise upgrade`.
- **`run-graph: decide` in the `fastgate.yaml` of fastgate's home, as a trial:** the run graph alone says what runs and what is reused, instead of the kept passes. The normal value stays `beside`, where the graph is only compared. The first run after the change runs everything once.
- **The skill has a folder `optimizations/`:** one page for each trap that makes a right config slow, with the slow config, the fast one and the proof, and a check of five steps to go through after each change of `.fastgate/`.

Removed

- **`fastgate plan --json` has no `covered` and no `tier` any more.** No setting of the new config leads to either: `covered` was always empty, and `tier` always `fast`. A reason of the kind `selects` is gone with them. A script that reads one of these can drop it.
- **The names of 0.8 for the limits and the tiers are gone.** `--budget`, `--timeout` and `--tier` are unknown flags: write `--case-limit` and `--limit`, and for a tier `when: asked` on the group. `FASTGATE_BUDGET`, `FASTGATE_TIMEOUT`, `FASTGATE_TIER` and `FASTGATE_SEED_BUILDS` get the warning for a variable that nothing reads (`FG2023`).
- **Error codes that only the old config could cause are retired.** `fastgate explain` still says what each one meant, and no number is ever used again.
- **`fastgate config migrate` is gone.** 0.9.0 is the last version that converts a `fastgate.toml`. A project that has not moved stops with one error (`FG2057`), which says so.
- **`shared_units` is gone from the results of `lint`, `format` and `typecheck`, and `shared_clippy` from those of the gate.** Boundaries that ask for the same check are one check with one name, so no result has a second name to tell. That counts for a further run under `also` too: one that asks for the same as another run is that one check and has no name of its own.

Changed

- `fastgate check` and `fastgate config show` run much faster on large projects: config loading avoids redundant tree clones and computes per-target setting trails on demand, `check` shares one checkout listing without hashing non-script files, follows commands and reads/scans JavaScript and TypeScript imports across threads, and caches tool-settings lookups.
- A check's short name alone (such as `fastgate run unit` or `fastgate why unit`) resolves when only one check in the project has that short name.
- Missing format tools now appear in the gate's and `fastgate lint`'s `no tool in the project:` line alongside missing lint and type-check tools, matching `fastgate check`.
- `fastgate init` in a Rust project without `Cargo.lock` suggests `cargo generate-lockfile` before the first run.
- `mise` and `rustup` are asked once per run for folders sharing the same deciding config files and environment, with in-flight waiting across threads and digest handoff to worker processes.

Fixed

- **A line with `!` in the `paths` of a boundary could stop the gate with exit 3** (`FG4021`), when the file that it takes out belongs to another boundary. Now the checks of that other boundary run, and no error comes.
- `fastgate why` says when a check has no `reads` instead of claiming `reuse: false`.
- `fastgate check` warns (`FG6024`) for a missing path-based service program when no earlier `run` step or recipe builds it.
- Config loading refuses a recipe and a service that touch the same file when either writes it, validates service `writes` globs, and refuses a group whose service (directly or through `depends-on`) reads a recipe output without naming that recipe (`FG2013`).
- A narrowed run of a multi-package Rust group without any test stays red instead of passing green.
- A lint, format, or type check whose files are all left out by `except` is no longer created, reported as missing a tool by `fastgate check`, or started by `fastgate gate`.
- A check with a service that enters a gate late after a file change reserves its service memory cleanly instead of failing with `FG6024`.
- When Clippy is missing or does not pass on the lint rung, the gate's typecheck rung explains that it could not borrow a pass from that lint check instead of emitting `FG9014`, and automatic-check selection messages say `check` and name opt-in checks accurately.
- **A cacheable green group that kept no pass in the first round now joins the last round** beside groups whose reused passes were taken back (`FG6036`), instead of ending the run in exit 3. If files keep moving during the last round, the run still refuses green and ends in exit 3.
- `fastgate uninstall` on Windows no longer refuses with `FG1030` when every run has ended. When a run was killed a moment ago, it waits up to ten seconds for the rest of it, on every system, and so does `fastgate update`.

## 0.9.0

A new config. It is YAML in one folder, `.fastgate/`, and most of what an old one said now comes by itself: a part of your code needs two lines, where it lies and its language, and gets lint, format, type check and tests. Generated files, services and your own commands have a file of their own each.

**Before you update:** 0.9.0 reads only the new files, and 0.8.1 is the last version that reads `fastgate.toml`. A project that has not moved stops with one error (`FG2057`), and `fastgate config migrate` moves it:

1. Keep 0.8.1 beside it for the projects that have not moved yet. Both share `~/.fastgate`:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.sh \
     | sh -s -- --version 0.8.1 --to ~/.local/share/fastgate-0.8.1 --yes
   ```

2. `fastgate config migrate` shows the new files and lists what it could not carry over. It also names each lint, format and type check that it switches off because 0.8 had none there. `fastgate config migrate --write` writes them. The old files stay.
3. `fastgate check`, then `fastgate gate --all`. Compare the number of tests with your last run of 0.8.1.
4. `fastgate config migrate --remove-old` takes the old files out, once Git holds them. Until then `fastgate check` names them. Commit both together.
5. `fastgate config migrate --global` writes `~/.fastgate/fastgate.yaml` from your `fastgate.toml` there. The old file stays as it is, because 0.8.1 reads it. Delete it when no project needs 0.8.1 any more. One with only comments in it, as 0.8 made it, needs no move.

**Checks have new names,** `<boundary>.<check>`, such as `api.unit` and `api.lint`. `fastgate run api` runs all tests of the boundary. Change the names in scripts, hooks and CI. Where a check has a new name, its passes, its usual times and its history begin anew, so the first run takes longer. The skill's page "From 0.8 to 0.9" has a table of every old key.

Added

- **Boundaries** (`.fastgate/boundaries/<name>.yaml`): `paths` and `language` are enough. fastgate finds each Cargo workspace, `pyproject.toml` and `package.json` below them. Without a `test`, all tests are one group, `unit`; write groups only where some tests need something of their own.
- **Lint, format and type check come by themselves** when the project has the tool: always for Rust, else when the tool has settings in the project, stands in its packages or under `tools`. Python has no format check yet, and Go, C, C++ and C# have none of the three: a `custom` runs your own tool. Boundaries that share a root and settings are checked in one call. `lint: false` switches one off, `except` leaves files out, and `also` runs the same check once more, for example for Windows.
- **Languages** (`.fastgate/languages/<language>.yaml`) hold what is the same for every boundary of a language: the tools and their versions, the build type, the time limit of one test.
- **Recipes** (`.fastgate/recipes/<name>.yaml`) make files that a check needs, such as generated types or a WASM build. A recipe can have several blocks. Each one is kept by itself, and blocks that don't need each other run side by side.
- **Resources** (`.fastgate/resources/<name>.yaml`) are services that stay on while tests run: a database, a Compose stack, a program in the background, an account elsewhere. You write the commands, `run`, `ready`, `refresh` and `cleanup`, and fastgate gives them free ports and names (`request`). Runs and worktrees that want the same share one service. A group of tests says what it needs: the service as it is, fresh for itself (`refresh: true`), or a copy for each test (`refresh: each-test`). Services need Linux with systemd; on macOS only a program in the background works.
- **Fast copies for any service.** With `several: true` one call of your script makes many copies ahead of the tests.
- **Each command of a service is a plain command,** also `cleanup`: `uv run`, `npx`, `env A=b` or a `wrap` before all of them need nothing special. `fastgate check` names a program that is not on this machine.
- **PostgreSQL as a script of your own.** The skill has `pg.sh`: a server in memory, your migrations once, and copies of the result. The login of a copy owns the copy and may make no other database.
- **Your own commands** (`custom`) stand in the gate beside the others, as lint, format, type check, test or check. `each` runs one for each file, and `report: junit` judges each test of it alone.
- **A free port, name or folder for each test program:** `request` in a group of tests or in a `custom`, for tests that start a server of their own.
- **A choice of Rust tests by name:** `only` picks modules or parts of names, `except` leaves some out, and both take several. So two groups can share a package.
- `reuse` says which earlier passes count, `true`, `whole` or `false`, for the project, for a boundary or for one check.
- **`fastgate check` names a forgotten `uses`** (`FG2068`): a Python, TypeScript or JavaScript test imports a file of a boundary that its own does not use, or a file that no boundary has. An edit to that file starts none of these tests, in 0.8.1 too, so write the line that the message names.
- `strict: [unowned-code]` makes the gate red for a changed or new file that belongs to no boundary. Documents, files in `.fastignore` and files such as `.gitignore` don't count.
- `fastgate config schema` has a schema for each kind of file: `--boundary`, `--language <name>`, `--recipe`, `--resource`, `--skip` and `--home`.
- **The skill is written anew for this form,** with pages on boundaries, recipes and resources, a page on moving from 0.8, templates for twelve kinds of project, and files that show every option with its normal value.

Changed

- **A gate no longer stops because the project has no linter or type checker.** 0.8.1 ended with exit 3 (`FG9014`) when the config had none. Now the gate goes on and names in one line what no tool looked at, and `fastgate check` says for each boundary which tool is missing. `fastgate plan --rung lint` ends with exit 0 there too.
- **A `tsconfig.json` that only names other projects is checked,** as in a new Vite project: each project that it names gets a type check of its own, such as `web.typecheck-app`. 0.8.1 stopped with exit 3 (`FG9007`) unless you wrote one for each. A project with `composite` is no longer red under tsc either (`TS6379`).
- **Clippy and rustfmt no longer need an exact release in `rust-toolchain.toml`.** 0.8.1 refused to run them without one (`FG9008`). Now the toolchain runs that Cargo would take, and what is in it counts for the pass, so after `rustup update` the checks run again.
- **A gate whose config does not load ends with exit 2,** as every other command does. 0.8.1 ended with exit 3.
- **A test file that nothing would run is an error,** such as a Vitest file in a project that shows no test tool. fastgate also knows test names of your own, from `python_files` of pytest, `include` of Vitest or `testMatch` of Jest. `test: false` says that it should not run them. In a boundary with groups of its own, a test file that no group takes is a warning (`FG2069`).
- **Words:** a time limit is `case-limit` for one test and `limit` for a whole check. The flags are `--case-limit` and `--limit`, and the variables `FASTGATE_CASE_LIMIT` and `FASTGATE_LIMIT`. `--budget`, `--timeout`, `FASTGATE_BUDGET` and `FASTGATE_TIMEOUT` still work.
- `fastgate config show`, `fastgate config explain` and `--set` speak in the words of the files, with dots: `checks.case-limit`, `api.unit.limit`, `reserve.cpu`.
- **An edit to a boundary, a recipe or a service asks only for the checks that use it.** After a change in `.fastgate/boundaries/web.yaml` the gate leaves `api` alone.
- **The gate asks for each check whose kept pass counts a changed file,** also a file that only its `reads`, a recipe or a service names. So it asks for a type check or Clippy too when a file changes that it read outside its boundary, such as a type of another one.
- **After an edit, a group of Rust tests runs only its packages that the edit reaches,** also when it lists its packages or sets `env`, `wrap` or a start folder. In 0.8.1 each of these ran the whole group.
- **An edit that no test reaches ends green,** with exit 0 and the line `no test reaches this change`. fastgate builds the packages that the edit reaches, so a compile error is still red. 0.8.1 stopped with an error there.
- **While a suite holds threads that it does not use,** such as one that waits for a server, a few Rust tests run beside it at a low priority. One that does not pass there runs again on a thread of its own, and only that result counts.
- **A slow group has `when: asked`** and runs only by name or with `fastgate run --all`. A gate or a merge never starts one, also not with `gate --all`. It names those that the change reaches in one line: `not run: web.browser (when: asked). fastgate run web.browser`. This replaces the tiers: `--tier` and `FASTGATE_TIER` stop with an error that says so.
- Commands of recipes and services see only `PATH`, `HOME` and a few more variables of your shell, those that you name in `checks.variables.keep`, and their own `env`. So a `DATABASE_URL` of yours never leads them to a real database.
- A service gets 3 GiB of memory in the queue's plan, or `resources.container-memory`, and more the next time when it was seen to use more. Its commands find the number in `$FASTGATE_MEMORY`.
- `fastgate init` writes the new files, a few lines for each part of the project.
- `~/.fastgate/fastgate.yaml` takes the place of the global `fastgate.toml`, and `.fastgate/local/` that of `fastgate.local.toml`.
- **One pytest (`split: false`) takes as many threads as it has workers:** one without `--numprocesses`, and with `flags: [--numprocesses=auto]` one worker for each thread that the check gets. The same words count in `addopts` of the project's pytest settings and in `PYTEST_ADDOPTS` of the group's `env`. fastgate sets `PYTEST_XDIST_AUTO_NUM_WORKERS` to that number. Before, a pytest without workers held every thread of the run and used one.
- **A large suite leaves threads for the Rust tests that run beside it,** by how much work each has. Before, a suite that started first could take them all, and the Rust tests waited until it ended.

Removed

- `fastgate.toml` and TOML files in `.fastgate/`. Only `fastgate config migrate` still reads them.
- `[database.<name>]`: a database is a service now, and `config migrate` writes it with `pg.sh`. `fastgate db` leaves the help with it; `fastgate db gc --stop` still takes away the servers of an older fastgate.
- `[[rule]]`, `[group]`, `reaches`, `covered-by`, `follows`, tiers and included config files. A boundary owns its files, `uses` hands an edit on, and `reads` names the rest.
- `needs`: write `recipes`, `resources` or, where only the order counts, `after`.

Fixed

- **A password in a service's file that is a plain word**, such as `test`, was hidden in all output, also inside the names of tests. It is now hidden only inside a URL. What only the running service knows, such as a token that its start writes, stays hidden everywhere.
- **What a command names counts by itself.** After an edit to a file or a folder that only a command names, such as `sh tools/run.sh tools/words.txt`, 0.8.1 answered with the old pass, and for the script its gate did not ask for the check. Now each of them counts by its content, in a recipe, a service and a `custom`, and so does each script behind it. `fastgate check` names what it can't follow. What a program opens beyond that has to stand in `reads`.
- **CMake configures again only for what `configure` names.** With `reads` or `looks` under `configure` in `c.yaml`, an edit of any other file no longer configures the project again.
- **A file that one boundary leaves out with a `!` line is checked by the boundary that has it.** In 0.8.1 `lint` ended there with exit 3 (FG4021). That error is gone.
- **A script whose name another command makes counts.** After an edit to `tools/one.sh`, which a script starts with `sh "tools/$(cat name).sh"`, 0.8.1 answered with the old pass. Nobody can know the name before the run, so now every file of the checkout counts for such a check, and fastgate names the line.
- **Code in a folder named `docs` counts.** 0.8.1 took a page such as `app/docs/page.tsx` for a document, so after an edit to it an old pass answered, and the gate said that there was nothing to do. Markdown, pictures and other files there still count only where `reads` names them.
- **A variable that the config sets reaches the test** also beside a PostgreSQL service, such as `PGTZ` or the address of a second database. fastgate left it out without a word. Those of your shell still stay outside.
- **Tests run again after an edit of their tool's settings above the boundary,** such as `conftest.py`, `pytest.ini` or `vitest.config.ts` in the main folder. In 0.8.1 the old pass answered.
- **A warning of a tool no longer ends its check.** 0.8.1 stopped with exit 3 and `FG9004` when ruff warned that two rules exclude each other (`select = ["D"]`), when `rustfmt.toml` had a setting that only the nightly rustfmt knows, and at such words of mypy, ty, oxlint, oxfmt, `tsc` and Node. Now the exit code and the report decide. A file that ruff can't read is a finding (`E902`), whatever rules you pick.
- **A check keeps its pass when its `reads` cover a `.venv`.** With `reads: [apps/api/**]` and a Python environment in `apps/api/.venv`, 0.8.1 stored no pass for most checks, because the links in there lead out of the project. A glob now looks into no folder that a tool fills, such as `.venv`, `node_modules` or `target`. The installed packages and the programs that Cargo built count for it, and any other file in there counts when `reads` spells its folder out, as in `apps/api/target/schema.json`.
- **A TypeScript type check no longer stops at a folder that you may not open** (`FG9004`), such as the data folder of a database. It leaves the folder out, as the other checks do.
- **No more question whether `README.md` and `LICENSE` belong in Git.** `fastgate check` and `fastgate plan` asked it (`FG2049`) in nearly every project.
- **A very busy computer no longer ends a run with exit 3 when fastgate asks the system many short questions at once.** They wait for their turn.
- **`fastgate resources gc` ends a service on a busy computer too.** It needs no thread for that, and still ended with exit 3 while other runs had them all.
- **A good pass stays when a test's name shows a pointer of Rust's,** such as `Py(0x000000003905c2c0)`, which is another number in each run. Now and then a run starts although a pass matches, to check the pass. With such a name it called the good pass wrong and deleted it, and after the second time the check reused no pass for 30 days.

## 0.8.1

Less waiting: in the first gate of a new checkout, in the first run of a pytest suite, with a database on Linux, and when several worktrees test at once. fastgate also begins to keep a run graph of each project, which decides nothing yet.

**Before you update:** your config stays as it is. On Linux with Docker's own engine, fastgate's PostgreSQL server has no published port any more, so a script of yours that finds the server by its port needs the label named below.

Added

- **fastgate keeps a run graph of each project:** what each check read, found and gave. It decides nothing yet, and your kept passes answer as before. All worktrees of a repository share one graph, and a second clone has its own. `[cache] run-graph = "off"` in the global config turns it off for every project; the default is `"beside"`.
- `fastgate projects` shows the size of a project's run graph, and `fastgate projects remove` takes it along. A graph that no run used for 31 days goes by itself, and one whose repository is gone goes after a week. Once a day, one that takes over 100 times the room of its newest results, with some room for its lists of files, is begun anew, and a line says so.
- **Each run compares what its run graph would have done with what your kept passes did.** `--json` holds the counts as `run_graph` and each target's comparison as `cache.graph`, and `fastgate why <target>` shows it in one line. The normal output says nothing of it.
- **`fastgate analyze graph` says whether the run graph could be trusted:** how often it would have given the same answer as your kept passes, with the time that each answer is worth, how much of the work was compared at all, and why the two differ. It names every target and check that the graph had a green result for and that ended red. Each run keeps its comparisons in the history for as long as the run is kept, and `fastgate export` carries them. An older fastgate can still open the store.
- **The run graph also keeps what a result ran with:** each tool version, container image and resource by its name, the test programs that ran, and which files the checkout had. Images stand there by their ID, and every other value, also the text of a filter, only as a keyed digest. A file name that holds the value of a secret variable is masked. Targets that share a service have their rows too, once the service has ended well.
- Whatever ends a kept pass ends the graph's result too, also a failure that the graph was not told of, such as one of an older fastgate. A result over 30 days old does not count.
- Trouble with a run graph never fails, stops or reddens a run. The run goes on without it, and one line in `run-graph.log`, beside the logs of its targets, says why. A damaged graph is begun anew for its own project alone, and its files are kept once. On a full disk only results are lost: a failure still ends what was green before.
- A run that was killed takes the older results of the targets that it had started out of the graph too, and the next run is compared again.
- **Two settings say how long fastgate keeps what it wrote,** both in the global config. `[retention] history-days` is for the history of your runs: 90 days, or 7 to 365. `[retention] cache-days` is for what a later run would only make again: passes, logs, reports and the build folders in fastgate's home that nobody used. That is 30 days, or 1 to 30, because no pass answers for longer. The newest pass of each target stays until it is 30 days old. The Setup page has both.
- **`fastgate projects` shows what the next clean-up takes of each project,** so you see it before a smaller number clears anything. `--json` has it as `next_cleanup`.
- **The graph of a run shows the builds that several targets shared.** Such a build stands in a column of its own between the scripts and the tests, with its packages and its time, and lines to each target that used it. A test behind it shows only its own time, so the times on a line add up. The time line has a row for each such build. A run in which no build served two targets has no new column: a target that built for itself says `build 2s, tests 5s` on its line.
- **The line below the graph names the build too in what set the end of the run,** such as `gen-types 3s, then the build of api and web 16s, then api-tests 9s set the end`. For a gate it names what set the end of each rung. Below it stand the longest waits for a build of another target: `web-tests waited 14s for the build that api-tests made`. A target that took its turn in one build folder is named after the one that built there before.
- **The end of a run and the text of a gate have the same line,** in a terminal and in the plain output, once these parts took 5 seconds together. `--json` has it as `end_set_by`, with each part and its time.
- **Improve names tests whose setup costs more than the tests,** with the fixture that costs the most, such as `database`. pytest, Vitest and Jest say how long a setup took, so only their targets have this (`FG6920`).
- **Improve sees which test a target waits for at its end.** From 5 full runs on, it names the test that ended last in most of them, how long it ran on after every other one, and so what a split wins: `It ended last in 9 of 12 full runs over 4 days, and ran on for 14s`. Before, it could only guess from the times of the tests. It still does for .NET and Bun, and for a command that reports its tests at its end.
- **Improve finds time limits that are far too high** (`FG6921`). When your config sets a `timeout` or a `budget` of at least ten times what the last full runs needed, it names the line and the value that would do. Its gain is the time of the runs that ran into that limit. Without such a run in the last 7 days, only `l` on the page and `fastgate improve --all` show it.
- **Improve names test targets that were never red,** from 100 full runs over at least a week on, with what they cost in a week (`FG6922`). That a target was never red does not show that it guards nothing, so look at what it guards first. If that seldom changes, `selection = "opt-in"` leaves the target out of a plain run and of the gate.
- fastgate changes no config and no test by itself. All four count from the runs that this version records, but for the time limits and the red runs, which the history already holds.
- `--json` says of each target which builds of other targets it used, who made them, what they cost and how long it waited (`targets[].shared_builds`). `fastgate status --machine --json` has the builds of a run that ended in `graph.builds`, and what each target waited for before its start in `held`.
- **`fastgate check --reads` says when a test opened a program that nothing counts,** such as `target/debug/app`, which another package builds: which target, which program, and the `reads` line that counts it. It sees a program too that a `.fastignore` line such as `/target/` leaves out of every pass. Until you commit that line, the old pass still answers after a new build of the program. `--json` marks it with `program`.
- **`fastgate why <target>` says why the tests of a CMake target ran again:** how many kept their own pass, which part of the others' keys changed since the last run, such as `its program (2)`, and which files of a working folder did. In a new worktree it compares with the last run in another build folder. The target's log has the same lines, and `--json` has them as `cache.programs`.

Changed

- `fastgate check --reads` no longer lists the files that Cargo keeps in its build folder for itself, such as its locks, nor the programs that the target builds from files that count.
- **What is too old goes only after an answer,** once a day and for two seconds at most, and the next answer goes on with what is left. Before, the history was cleared while a run's result was stored. fastgate now keeps 90 days of it, where it kept 92, unless you set another number.
- **A full disk takes the builds that nobody used for longest first,** of every project and of each kind that fastgate makes: shared Rust build folders, CMake builds and the builds of lints. Of those last used on the same day, the largest goes first. A build of the last 24 hours goes only when no other is left, and one that a run holds never. Before, only shared Rust build folders went, and each project kept the one it used last.
- The longest time that the live view's Activity and Analytics pages show is "All days", which is as much as you keep. `fastgate status --activity` takes `all` for it.
- **One wait has the same words everywhere.** `fastgate queue`, `fastgate queue why`, `fastgate status --machine`, the live view and the end of a run now all say `for memory`, `for threads`, `for a build folder`, `for a script` and so on, and the queue's numbers follow: `waited 48s for memory, started by you: it needs 4.0 GiB and 2.1 GiB is free`.
- The targets of a gate say how long they stood in its line and what for, as those of a run do: in `in_run_queue_ms` and `in_run_queue_reason`, and in the live view.
- A target that waited for a script it needs now has the reason `step` in `in_run_queue_reason`. Before, it had `setup`, as the targets that start first have.
- **On Linux, a test talks to its database without Docker between them.** Until now Docker published the port of fastgate's PostgreSQL server, so a program of Docker's carried every byte between a test and its database. The server now runs on the machine's own network and listens on `127.0.0.1` alone. In our measurement with a small project of 400 tests on 8 cores, a run took 28% less time and 18% less processor time with the Debian image of PostgreSQL, and 20% and 12% less with the `-alpine` one. Nothing in `fastgate.toml` changes, and a test finds its database under the same variables.
- The server asks for its password there. The official image lets every user of the machine in at `127.0.0.1` without one, so fastgate turns that off. It then tries both from outside: only a server that took the password and refused a sign-in without one is used. Any other server is removed and started again with a published port.
- **`docker ps --filter publish=<port>` finds nothing for such a server,** and `docker port` shows no port of it. A script that looks for the server's container finds it with `docker ps --filter label=fastgate.db.port=<port>`, whichever network it is on. Inside the container, leave the port out of the address, as in `psql -h 127.0.0.1`: it is no longer always 5432.
- **A table that names `{container}` keeps its published port, as before,** because something reaches the server inside it on port 5432. A build that migrates in a container of its own needs that name no longer: on Linux with Docker's own engine, `docker run --network host` reaches the server at `{url}` as it is.
- The port also stays published for a `[database.<name>]` whose `initdb-args` choose how users sign in, or whose `settings` say where the server listens, and with Docker Desktop, rootless Docker, Podman, WSL and a Docker on another machine.
- **C code that Clippy and the tests both need is built once in a gate.** With crates such as `aws-lc-sys`, `librocksdb-sys` or a bundled SQLite, a gate in a new checkout compiled the C code twice, because Cargo runs a build script again for other profile values and the tests are built without debug info. Clippy now takes the tests' values for those crates and for what their build scripts need. On a server with 8 cores, the first gate of a small crate that uses `rocksdb` takes 126 s instead of 285 s, and the one of rustls 35 s instead of 42 s. The tests' build and the findings stay as they were. Your own `cargo clippy` in the same `target/` builds these crates once more for itself, so once per checkout it or the first gate after it takes longer, by 13 to 15 s in ruff, and `target/` grows, by about 440 MB in ruff.
- **The first run of a pytest target uses its threads to the end.** That run knows no times of the test files yet, so one process could still have half a minute of work when the others had ended. Now a new process takes the files that wait there. All keep the project's own order, a file that fails gets its second look as before, and from the second run on the known times decide.
- An unchanged run answers a little sooner in a project with many files or many targets. fastgate asks Git its questions side by side, and the threads of a run no longer wait for each other when they look up a file.

Fixed

- **A run in one worktree of a Go project no longer makes the packages of the others run again.** Go finds the result of a package by the list of files that its tests opened last, and worktrees share the place of that list. So after a run elsewhere, a small edit ran every package again that reads a file: in Prometheus it took 53 s instead of 9. Each checkout now gets its own lists back before a run. A new worktree still takes the results that hold for it.
- **One cold build no longer makes every later run look slow to the queue.** fastgate planned with the time of the run that had kept the most cores busy, and that was often a cold build: it expected 209 s of a run that takes 45. So a run that was about to end counted as one that still takes minutes, and the next one started on the few threads that were free just then and kept them to its end. Now it expects the time of the last run.
- When a fresh run contradicts a kept pass (`FG6037`), a run that was already going on can no longer keep its own result from before that.
- **Improve has suggestions for projects with very many tests too.** With more than 75,000 test times in the last runs of all its targets, such a project got no new suggestion from its runs at all. Now each target's newest runs count first, as far as that limit goes.
- **What CTest notes of its own calls no longer costs a pass.** Each call of `ctest` writes anew how long the tests took, into `Testing/Temporary/CTestCostData.txt` of the build folder. Behind a step without `inputs`, that file counted, so a command that calls `ctest` ran again each time, also when nothing had changed. fastgate now knows CTest's own files wherever the build folder lies. Any other file in that folder still counts, because tests may write there. `fastgate check --reads` no longer lists them.
- **A run with a write cap no longer stops because of a disk that it has not used yet.** Until the first byte goes to or from a disk, Linux names that disk without any numbers. fastgate took this for a damaged counter and ended the run with `FG8011`, "write cap cannot be measured". Now such a disk counts as nothing written.
- **A run that waits for memory names the limit that holds it back.** With a memory limit above it, such as a container's, it named that one even when the whole machine had less left.
- **The first run of a pytest target also spreads the test files behind a link over its processes.** This is about a link to another folder of the project, such as `tests/core` to `core/tests`. Before, all its files ran in one process, so the run took as long as that one. Later runs know the times, and spread them already.

## 0.8.0

Several worktrees can test side by side without standing in each other's way. A config no longer holds numbers of threads or memory, because fastgate finds them itself. The live view shows where your time goes and what to change first. And several ways in which a run could stay green from an old pass are closed.

**Before you update:** an old config still works. `threads` and `[share]` bring one warning each, and `fastgate config migrate` takes them out. If you used `[share]` to keep a shared machine free, make `[reserve]` in the global config larger. Each target that had a `threads` number, that uses a resource or that needs a step with `inputs` runs once more after the update.

Added

- **The live view's page Analytics shows where the time of your runs went.** Its tabs are Summary, Compare, Waits, Reuse and Failures, and each says what its command says: `fastgate analyze`, and `compare`, `machine`, `reuse` and `failures` after it. `t` changes the days and `p` the project, and `c` copies the command. The page opens at once and reads the runs in the background.
- **Compare holds the runs against the days before, or against another version of fastgate** (`w`). It counts how many targets got clearly faster or slower, and a row says how much less or more, no clear difference or too few runs, as the command does.
- **`e` on Analytics reads an export from another machine:** one of the zips that `fastgate export` wrote, with every tab.
- **A run and a gate name a test that hangs.** When a test goes on far over its usual time, the live view, the plain output, the run's log, `fastgate queue` and `fastgate status --machine` say which target, which test, how long it has run and its usual time. "Far over" is one rule for every project: more than twice the usual time and at least 10 seconds over it, or for a new test more than a tenth of its time limit. It is only said: nothing is stopped or failed for it. Rust, pytest, Vitest, Jest, Go, CTest and `per-file` commands name the test or the file. For Bun, .NET, Unity and other commands, the line names the target and how many of its tests are not back.
- **A gate shows what it does while it runs.** Its tests have the live view, the short lines of the plain output and the rows in `fastgate queue`, `fastgate status --machine` and `fastgate tui` that a run has. Each unit of its lint, typecheck and check rungs stands there too, with how long it runs. Before, a gate said nothing until its end. A gate that begins again, because it met its memory limit or a file changed while it waited, says why in one line and goes on with its time, and what had passed counts as done. One that stored passes answer still prints only its result.
- **The report of a run or a gate that was stopped, or of a target that met its time limit, names the tests that were still running,** with how long each ran. A gate names its linters and type checks there too.
- **A run has a second picture beside its time line: the graph of what needed what.** Scripts, checks and tests stand from left to right, with lines from each script to what needed it. It marks what ended last and the script that it started after, a script that failed says how many targets it blocked, and a red test how many had not started after it. `v`, or a click on the name, switches between the two, on Now, on Runs and on the page of a run, and the view remembers the choice. While a run goes on, the graph shows what is at work, what is ready and what waits for which script.
- In a large run, the targets of the graph that need the same scripts stand in one line with a count. What ended last, the target that you chose and the first red one always stand alone, and a line that holds a red target has the red sign and says how many failed. A click on a line shows each of its targets, and `z` shows all.
- In a window too short for the log of a run and its picture, `v` now shows the picture in the place of the log, and `Enter` the log. Before, no key showed the time line there.
- `fastgate status --machine --json` has the same for each run: `graph` for one that ended, and `steps` and the `needs` of each target for one that goes on. `why_ran` says why a target ran again.
- **Each run and each gate records what it held of the machine over time,** and the JSON report shows it as `widths`: when it began to wait, when it started, and each later change of its threads, with its memory from then on. Beside each stands what the queue counted at that moment: the threads that other runs held, the cores that they really used, and the cores that other programs used. So you can see afterwards whether a run waited, or stayed narrow, because the machine was busy or because other runs held threads they did not use. An older fastgate can still open the store, and the runs that it writes have none of this.
- **Improve says when a database runs on an image that costs time.** PostgreSQL on an `-alpine` image gives memory back to the system after nearly each statement, and takes it again for the next one. In our measurement with a small project of 400 tests, the Debian image of the same version took 28% less processor time and 25% less time. fastgate knows such an image by what the server says of itself, not by its name. Debian sorts text in another order. The suggestion (FG6919) names the setting that keeps the order of Alpine: `initdb-args = ["--locale=C.UTF-8"]`. A server that a resource file starts is not seen.

Changed

- **The live view's page Improve is one list of what to change first.** It holds the suggestions of your gates, the findings of `fastgate analyze` and the build folders that no run used for a week, with the time or the disk room that each can win. The most time comes first. Before, it worked out some numbers of its own that no command showed.
- **On Improve, one target and one cause are one row.** Its details say what it costs and every way to change it, such as splitting the target or looking at its slowest cases, each with its status and its command. `Tab` goes to the next way, and `x` sets the status of the one in view. A row says the target first and then what to do, and never a key such as `FG6914:test:api:`.
- **Improve leaves out what nobody can act on:** suggestions that the last gate no longer found, and those with no measured gain. The last line says how many there are, and `l` shows them. One that a person marked stays in the list while a gate finds it.
- **`fastgate improve` prints the same list,** joined in the same way with the findings of `fastgate analyze`. `--all` lists what is left out too. `--json` always holds everything, with the new list `changes`.
- **A config no longer says how many threads a target gets. fastgate finds that itself.** A number that fits one machine is wrong on the next, so `threads` is gone. In its place is one word, `parallel`, for a target, a boundary, `[test]`, `[lint]`, `[format]`, `[typecheck]` and the tables of a language. For a test tool it is true: write `parallel = false` when its tests may not run beside each other. For a plain command it is false, unless the command reads its number of threads from `FASTGATE_LEASE_THREADS`.
- **An old `threads` still works.** `threads = 1` is read as `parallel = false`, and a larger number as `parallel = true`. One warning for the whole run says so, however many there are. `fastgate config migrate` writes the word where it changes something and takes the number out elsewhere. Each target that had a number runs once more after the update, because the number was a part of its stored pass. **If a suite that starts a service of its own turns red after the update**, its number may have kept the workers within what the service has room for. Give the service room for all of them: `fastgate config migrate` names the suites that had a number above 1.
- **Two commands of one run that build in one folder take turns.** Neither CMake nor Ninja keeps a second build out of its folder, and two at once break each other's files. fastgate reads the folder from the words of a command: `cmake --build <folder>`, or `ninja` with `-C` or in the folder it starts in, also inside `sh -c` and after `cd`. The one that runs may use all threads, and the report says `builds` for what the other one waited for. Commands with a folder each still run side by side, and so do those of other tools.
- **Two `cmake` targets of one run with the same build options take turns too.** They build in one folder, and the second one waited for it with its threads held, so other targets went without them. Now it holds none until the first one has ended. Targets with other build options or another `wrap` have a folder of their own and still run side by side.
- **A config no longer limits how much of the machine a project may use.** `[share]` is read no more. A run may use the whole machine except what `[reserve]` in the global config keeps free, and fastgate divides that between the runs. A config that still has the table works: one warning says so, and `fastgate config migrate` takes it out. If you set it to keep a shared machine free, make `[reserve]` larger. For one gate, `--max-threads` and `--max-memory` stay.
- **The cases of a Rust target or a `per-file` target with a service of its own for each case run side by side without a number.** Such a service has neither `share: run` nor `release`. Before, without `threads` they ran one after another. Now fastgate runs as many at once as the threads and the memory of the run hold, and the run still starts as soon as one case fits. If the service cannot run twice at once, for example because of one fixed port, write `parallel = false` in its target.
- **A command that names `FASTGATE_LEASE_THREADS` gets several threads without a word in the config.** fastgate sees the variable in its `command`, `env` or `wrap`. Only when a script alone reads it does the target need `parallel = true`. `fastgate config migrate` leaves the word out where the variable stands.
- **A fixed number of copies, such as `copies: 3` in a resource file, no longer needs as many free threads.** Its processes need memory, and share the threads that the target gets. Before, a run with fewer threads stopped with "3 copies require at least 3 threads". A command with copies needs no word for its threads either. A range, `copies: { min: 4, max: 9 }`, now also runs on a machine with fewer threads than its smallest number of workers.
- **`fastgate check` warns of a `command` target that calls `ctest`** (`FG2064`), itself or in a step, and so does a run that keeps or uses its pass. Such a pass counts only the files that the config names. After an edit to a header elsewhere, the old pass still answered, and nothing said so. `runner = "cmake"` counts every header that the compiler read. The guide has the rule for every `command` target.
- **A test of a CMake target keeps its own pass in a checkout that holds ignored files too,** such as a `build/` of your own or a `compile_commands.json`. Before, one such file made every test run after each edit, although `.fastgate/reads.toml` let each keep its pass, and nothing said so. Now the tests of a run keep their passes when nothing opened such a file meanwhile and no new one came. Otherwise the run names the file (`FG2065`), because a test may have read it. A file that changes, comes or goes in a `build/` between two runs starts no test. After a new ignored file or folder beside it, each test runs once.
- **An edit to one generated test runs only that test.** A build can make the sources of many tests into the one folder that all of them run in, as mbedtls does. Before, one changed source there made every test run, although only one program was compiled again. Now such a source or header counts through the programs that were compiled from it. A made file that no compiler reads, such as a list of test data, still counts for every test in its folder, and so does a made source that a test opens itself.
- A gate says a warning about the config once. Before, it stood under each step that read the config.
- `fastgate config migrate --databases` no longer asks for a `threads` on a pytest target whose workers each have a server. Without one it writes a range up to the 15 workers that fastgate gives such a target at most.
- **Test targets that run beside each other share the threads by their work.** pytest, Vitest, Jest, Bun, Go, CMake and .NET read their number of threads once, as they start, so one that started on a single thread stayed there. Now each gets the part of the run's threads that its work is of all the work, so that all of them end at about the same time. A large suite beside small ones gets nearly all threads, and many small targets run at once. Its work is what a full run of it took before, also the time in which its tests only waited. A target that has not run yet gets at least the square root of the run's threads. A part of a target counts with the times of its own tests, and gets at least the square root too, because nobody knows how long its tool loads before them.
- **A test target takes no more threads than it has tests,** as its last full runs counted them, when it builds nothing first. The other targets of the run, and the other runs of the machine, get the rest.
- In every details panel, a dividing line has no words in it. The name of the part stands in bold on the line below.
- `fastgate analyze compare` says "faster" and "slower" for time. For core time and threads used it still says "less" and "more".
- `fastgate analyze` says in one number how much of its core time is unknown: the targets for which nobody measured it. Before, one line counted targets and another line counted runs. In the JSON, `lacking.core_targets` is that number.
- **A script that failed is said once, as what it is:** "`ui-bundle` failed, so 4 targets did not run", with its log. The plain output, the run's log, `fastgate last`, `verdict.reason` in the JSON and the live view all say it so. Before, they named one of the targets that needed the script, and the live view counted the other ones as failed too. In the live view, `Enter` on the run shows the script's log.
- In the tables of the live view, the count of the rows out of view, such as "6 more above", no longer stands on a line.
- At its end, the live view of a run that could not go on shows the notes of the error, as the plain output does. The text of a gate shows the notes of its tests' errors too, which often hold the cause. Before, only its JSON had them.
- `fastgate improve` counts for a single long test at most what splitting it wins. Before, it gave the test the whole time of its target.
- **Two linked worktrees of one Rust project get a build folder each once their waits show that it pays.** Before, a run filled a second shared folder only when it alone had waited longer than the first build of the project took, so a project whose runs wait a minute at a time never got one. Now the waits of all its runs in the last seven days count together. When they pass the time of the longest first build, the next run that finds every folder busy fills one more, up to four. It does so only when the machine has threads and memory for it at that moment, and the disk keeps its free space after a folder as large as the largest one. A worktree now also goes back to a folder that it built in before, because in another one it builds all its own crates again. It moves to another free one once its own waits took as long as that build, or when its time to wait is over.
- **A nearly full disk gives the extra build folders back.** When a disk is below its floor, a run already removed the builds that nobody needs. If that is not enough, it now also removes shared Rust build folders, the one unused for longest first, and keeps for each project the one it used last. A line on stderr says so. The project's runs then take turns again.
- **A run no longer holds threads while another run of the same checkout builds.** Cargo lets one of them use the checkout's `target/` at a time, so the second one held its threads and waited. It now waits in the queue without threads until the first build has ended, and `fastgate queue` says "run ... builds in the same folder". This holds for a run whose targets all are Rust targets without steps. It waits for half of its time to start at most, and a run that cannot wait starts as before.
- **After an edit, a pytest run with `--changed` says red sooner.** Before, each group of test files started with those that import the edited code. The failing test ended early then, but its failure was not certain, because other files had run before it when it last passed. So fastgate ran every test to the end, and that file once more behind its old neighbours, before it said red. Now each group keeps the project's own order, and a failure counts at once when the same files ran before it as in the last pass.
- **A certain pytest failure shows at once,** while the other pytest processes still end their present tests. Before, it showed after the last of them had ended. With `--no-fail-fast`, a target in several pytest processes still tells its failures at its end.
- **A gate that is stopped at its own memory limit asks once more,** for at least twice as much and at most what its limits allow. It then runs again by itself, and what had passed by then is not run twice. The report says so in one line (FG8038). Before, such a gate ended with exit 3 and FG8011. A gate that is stopped a second time, or that had about all it may have on a single thread, still ends so and says what to do. A gate in which a test had already failed does not ask again: it ends red with exit 1 and names the test, and the stop stands beside it. Before, such a failure was lost when the stop came before the test step had ended.
- After a gate was stopped for memory, the next gate of the same tests asks for more from the start, as `fastgate run` does.
- **A run that was stopped with all the memory it may have gets fewer threads next.** Nobody has to change a number. The next run gets half the threads, and a gate runs again so at once. What each thread of that run used says how many threads the memory holds, so the number grows again by itself. More memory still comes first: a run gets fewer threads only when there is no more to have. The report says so (FG8039). Before, the message told you to set a smaller number of threads yourself.
- What fastgate says when memory runs out names what helps: `[reserve]`, `[db] memory` and `container-memory` in the global config, or a lower `min` in a resource file.
- **Ctrl-C and `fastgate queue cancel` let a run clean up for 10 seconds,** as a run that stops at its first failure already did. Before, the run was killed after 3 seconds, or at once when more than one target ran and it was cancelled, so a suite could leave its container or its test database behind. A process that ignores the request now holds the run for 10 seconds. Windows has no such request, so nothing changes there.
- **A second Ctrl-C ends the run at once.** The targets are killed, and on Linux the report still has what had ended before. Only a press half a second or more after the first counts, because script runners such as `npm run` pass the first one on to fastgate a second time.
- **`fastgate check --reads` also names what a step reads.** The watch now begins before the steps of the target. The steps of a `parts` target still run before it.
- `fastgate check` names a step without `inputs` before a target whose boundary leaves out some files. If the step reads one of those, no run notices an edit to it.
- **The keys `git-ignore` and `[cache] default-excludes` do nothing, and `fastgate check` now says so** (`FG2032`). They had no effect on a pass since 0.7.0, but the guide still said that `git-ignore = false` counts ignored files. To count one, name it in `reads`, in a boundary's `include` or with a `!` line in `.fastignore`.
- A gate asks mise once which variables its `[env]` sets, and no longer once for its tests and once for each other rung. It asks again after it started a program or waited in the queue, and when one of mise's config files, a tool or a variable changed.
- **The targets of a run share the search for their programs.** Before, each target walked the whole search path for itself, twice in a run that changes nothing, and started up to seven threads for it. Such a run with many targets now takes clearly less processor time. The run's report goes to its file in one piece, where it took thousands of small writes.
- **A tool that never answers is waited for once in a run,** as a `wrap` is since 0.7.3. fastgate asks a tool such as `bun` for its version and gives it 60 seconds. Before, the start of the run, its coordinator and the target's worker each waited that long, and under a `wrap` the tool was started once more to install it. A gate now goes on from what it knows when it looks again, for a tool and for a `wrap`, and waits once more only after a command of the project ran. A tool that is only slow, and answers in time, counts as ever.
- `FG4026` says how long the run waited in all for the tool or the `wrap`, in a note and as `waited_ms` in the JSON report. A gate names it once, and no longer under each rung.
- **Each test gets its copy of the database sooner.** fastgate copies the files of the template, where PostgreSQL by default sends each page through its log. In our measurement with a small project of 400 tests, that took 7% less processor time and 7% less time. The larger the template, the more it wins: with one of 40 MB a third of the time, and with one of 190 MB more than half. The PostgreSQL recipe of the skill does the same. Copy its `postgres.sh` again to have it.
- The PostgreSQL recipes and the template `fullstack` of the skill name a Debian image, `postgres:19.0` in the place of `postgres:19.0-alpine`, with a line on the order of sorted text.
- **When mise does not trust a config file, `FG4026` names the file and the command for it,** `mise trust <file>`. This is usual in a new clone whose `mise.toml` sets variables. Before, it only said that a question to mise "did not succeed".
- **Clippy, rustfmt and the type checks lose far less time around the tool.** After an edit, fastgate read each Rust module again from its first to its last line on one core, looked at every folder above each file twice, and read a workspace's manifests again for each source that rustfmt checks. Now it reads only what a file says of its modules, on all cores, and looks at each file and each manifest once.
- **In a new clone, a new worktree or a copied checkout, `gate`, `lint`, `typecheck`, `plan` and `run --changed` are faster until somebody runs `git status` there.** Git writes the files of a new checkout in the same second as its index, and cannot trust their times then. In a copy, such as a restored CI cache or a Docker `COPY`, every file is another one than the index knows. So Git read all of them again each time that fastgate compared the checkout with it. Now Git refreshes a copy of the index once, and fastgate keeps that in its home for the next comparisons and commands. It never writes the checkout's own index. In our measurement with ruff (10,000 files, a server with 8 cores), a `plan` after the first command took 0.07 s, and before 0.67 s in a new worktree and 1.28 s in a copy. A checkout in which `git status` ran was fast before and stays so. `fastgate status` takes such a copy and makes none.
- A lone `lint` or `typecheck` compares the checkout with Git three times and no longer four.
- **An unchanged run of a project with many targets and config files answers sooner.** In our measurement with prometheus (90 targets, 107 config files, a server with 8 cores), it took 0.42 s, and before 0.67 s.
- **After a Rust build, fastgate waits for the disk once** and no longer once for each crate that was built.
- **The plain output of a run says when an uncommitted config cost a pass.** While `fastgate.toml`, the file of a boundary or a `.fastignore` has an edit that is not committed, a target runs though its stored pass matches. One line at the end of the run now names the file, in the words of `fastgate why`. Before, only `fastgate why` and the JSON said it.

Fixed

- **A very busy machine no longer ends a run with a write limit as "could not run"** (`FG8011`, "the owned cgroup counter could not be read"). fastgate gave the read of the counter only 50 ms. It now waits for it as long as for any other file of the system.
- **A red run says what failed, also when systemd is busy.** When a test fails, fastgate stops the other targets, and it asked systemd to end them. When systemd took more than a few seconds to answer, the run ended as "could not run" (exit 3, `FG8011` for each stopped target), and the test that had failed stood behind those messages. Now the kernel ends the processes and says when they are gone, and systemd only clears up after them. A process that is still there after 2 minutes is reported as before.
- **A very busy machine no longer ends a run as "could not run" where fastgate has no systemd slice,** as in most containers (`FG8011`, "process group listing deadline elapsed"). fastgate then lists the processes of the machine to know which ones a target left, and gave that list 2 seconds. It now has the whole time of the check that it belongs to.
- **The wait for room in a report no longer holds time in which nothing waited.** `start_wait` also counted fastgate's own looks at the memory and the disks, which each command has before it starts. A target with many commands showed more than it waited, and the target's log said another number. Both now count from the first look that finds no room.
- **A very busy systemd no longer ends a run as "could not run".** Every run asks the one systemd of your account for a place for its commands. When many runs start at once, the answer can take longer than the 20 seconds that a run waited. It now waits up to 2 minutes, and after 10 seconds it says so: "waiting for systemd to start a scope". If no answer comes, the error says how long the run waited.
- **Ctrl-C ends a run at once while it waits for systemd.** Before, a run that had only begun could go on for 20 seconds.
- **A database template is built also when your account can watch no more files.** fastgate watches the inputs of a template while it builds it. Linux gives each account a limited number of such watches (128 "inotify instances" by default), and editors and other tools can have them all. The run then ended with "could not watch template inputs". Now fastgate compares the files and folders before and after the build instead, by their size and by when they were last written or changed. An edit during the build still drops the template, also one that was undone.
- **A run of several targets no longer gives up its wait at the time limit of its first target.** With `timeout = "2m"` on the first one, the whole run ended after two minutes in the queue as "could not run" (`FG8011`), also when the others had an hour. The longest limit of its targets counts now, for a gate too.
- **A command that ended by itself just after its time limit now counts as over its limit.** On a very busy machine, fastgate can wake so late that the command has already ended. The run then said "the time cap expired before workload exec could be confirmed" (`FG6024`), as if the command had never started. Now it is reported like every command that fastgate stops at its limit, and its own exit code no longer counts, so a CMake build or a `dotnet restore` that ended too late is not taken as done.
- **A stopped run no longer kills a program that nobody asked to end.** When a script was asked to end, then started a program and left it behind, the stop did not always notice. It waited its whole 10 seconds and then killed that program, which could not clean up. Now it is asked as soon as the script has ended.
- In a small window, the tile of the last run no longer cuts its words, as in `33 seconds a…`.
- The tile `Tests` of an opened run no longer says `all of them` when a target failed or could not run before it had a test to count. It now counts those targets.
- **A run that is killed after a failure no longer leaves an older pass behind.** Before, a run with `--filter` or `--case` whose processes were all killed at once, such as by a closed terminal or an out-of-memory kill, could leave the target's older pass over the same files, and the next run answered green from it. Now the next run starts the target. The same holds from the first red case on while the run still goes on, also under `--no-cache`: no other run takes the older pass then.
- **A failure ends the older pass also on a full disk.** Before, a failure that could not be written down was forgotten, and the older pass answered again once there was room. Now fastgate deletes the target's stored passes instead, and a run that began before the failure stores no pass once there is room again. The same goes for the kept passes of CTest tests. While the store takes no new file at all, no stored pass answers, so each target runs, and a warning says so (`FG6047`). It also says when an older pass could not be withdrawn.
- A failure is on the disk before the run ends, so a power cut after that does not bring an older pass back.
- The clean-up of the stored passes no longer removes the memory of a failure while a pass from before it can still answer. Such a memory goes after a month.
- **fastgate no longer dies without a word when a btrfs disk is full.** The system ended it when a write to its history found no room. Now a run gives its result with a warning that the history could not be opened (`FG5010`), and `fastgate analyze` ends with that message.
- **Below a memory limit, a run no longer waits for memory that is free.** In a container or a systemd slice with a limit, fastgate took what its running runs held off the limit twice: as used, and as promised to them. With a limit of 16 GiB and one run that held its 7, a run that asked for 6 was told that 2 were free, and not 9. A running run that wants more memory was held back in the same way. This needs a user systemd manager, which gives each run a cgroup of its own. With `FASTGATE_GUARD=off` nobody can tell what a run holds, so there it still counts twice.
- A run that stalls for want of memory under its own limit now counts as stopped at that limit. The next run asks for more. Before, only a run in which the kernel ended a program did.
- **Each process of a stopped run gets one `SIGTERM`.** Up to three parts of fastgate each asked every process, so the second request could end a clean-up that the first one had started. Now each part asks only the one below it, and the last one asks the target. When one of them has died, the one above it asks what that one left.
- A parent is always asked before its children, whichever part of fastgate asks.
- **Ctrl-C while fastgate asks a tool, a `wrap`, Cargo or Git now ends the run at once.** Before, a run of two or more targets went on for 14 seconds when the answer did not come, and a gate for up to a minute, or for as long as Git took. And a question to Cargo or under a `wrap` could stay behind and go on after fastgate had ended.
- **After Ctrl-C, a target that never started is reported as stopped, `FG6027`,** and no longer as a program that could not be started, `FG6024`, whose text asks you to install a missing tool.
- **A run that waited 10 minutes for room below a memory limit now goes before newer runs below the same limit.** Before, smaller ones could pass it without end. Runs outside that limit still start.
- **The same holds for a gate with `--max-memory` or `--max-threads`.** Its limit counts for everything that runs in its checkout, so a `fastgate lint` or a `fastgate queue exec` there could pass the waiting gate again and again. After 10 minutes the gate goes first. Other checkouts still start.
- **A target keeps its pass when a step clears its output folder and makes it again,** as most bundlers do (`rm -rf dist && vite build`). When one of the step's `inputs` lay beside the folder, such as `index.html` beside `dist`, the target ran again each time, also when nothing had changed. The same cost each new checkout one extra run. Name the folder in the step's `outputs`. The same holds for a step that writes a new file and moves it over the old one (`mv app.tmp app.js`), whether a `reads` line names the file or reaches it by a glob. A folder that anything else moves during the run still costs the pass.
- **When a step writes a file that the pass of its target counts, fastgate now names the line that helps.** The reason why no pass was kept offered `rewrites` for the target, and `FG6038` offered only to leave the file out. Now both say that the target did not write the file, name the steps that ran before it, and ask for `outputs` on the step that writes it. When the times of the files do not tell who wrote them, the reason names both lines.
- **After an edit, one run is enough to keep the pass of a target whose tests read what a step makes,** when Git ignores the file, it lies in the boundary, and the `outputs` of the step name it. Such a file is a bundle in `web/dist`, or one that a Rust test names in `include_str!`. Before, fastgate could take the step's own write for a change during the test (`FG6038`), and then every run started the target anew. Several Rust targets that share one build got their passes one at a time: four of them needed five runs, and so did the parts of a `parts` target. When anything but the `outputs` changed while the step ran, such as a source file that somebody saved, no pass is kept, as before.
- **A changed file in a folder that a step or a resource had made could go unseen.** It happened when a step, or a `prepare` or `start` command of a resource, made a folder that Git ignores for the first time, such as in a new checkout or worktree, inside the boundary of the target. fastgate then did not notice that a test read a file there. When that file changed later, by hand or by another program, the next run could still answer green from the old pass. Of the steps, only one that names its `inputs` had this gap. fastgate now looks at what is there after these commands, before the target starts. A target with such a step or with a resource does not use the passes of an older version, so it runs once more after the update.
- **A changed file that a step had made could go unseen when the `outputs` of the step name its folder,** as in `outputs = ["web/dist"]`. This is about a file that Git ignores inside the boundary of the target. When it changed by hand or by another program, and the step then left it as it was, the next run answered green from the old pass. Only `web/dist/*`, `web/dist/**` and the name of the file itself were watched. Now `web/dist`, `web/dist/`, `web/*`, `**/dist` and every other way to name the folder mean the same. So does the name of a single file beside files that Git lists. When a test itself changes such a file after it read it, its pass is not kept, and `FG6038` says so with the `rewrites` line that helps. `FG2048` no longer names a file that the `outputs` of a step name. This needs Linux, as before.
- **The same holds for the files in the subfolders of such an `outputs` folder,** such as `web/dist/assets/app.js`. Before, no way to name the folder made fastgate see a changed file there, not even `web/dist/**`. It looks at up to 1,000 subfolders for each target. With more, it looks only at the files directly in the folder, and `FG2051` says so once: name the files that tests read in `reads`. It does not look into a `node_modules`, a `target` or a folder that is marked as a cache.
- **A folder with a wildcard before it and a slash at its end, such as `packages/*/dist/`, matched nothing.** In the `outputs` of a step, its target ran again after each edit. In the `inputs` of a step, as in `packages/*/src/`, an edit there started nothing, and the old pass answered. Both now mean the same as without the slash.
- **A run no longer waits for memory while most of it is free.** On a machine with many cores, one program at the memory limit of its own container or gate was enough: the kernel then reports high memory pressure for the whole machine, and fastgate held each start back, with a line such as "waited 46s for room to start a command". Memory pressure now holds a start back only while less than a quarter of the machine's memory is free too, and the reason names how much that is. The memory floor and the reserve hold as before.
- **A run on a very busy machine could stay on one thread to its end.** To take more threads, a run asks systemd for a higher memory limit. When the first answer took longer than two seconds, the run asked again every five seconds, but listened for only a tenth of a second and then hung up. It now keeps the question open and hears the answer at its next look.
- **A suite that is short only on many threads no longer starts on one.** Most test tools keep the number of threads they start with, so a suite that takes 9 seconds on six threads can take 48 on one. fastgate took every suite with a best time under 10 seconds for a short one, and started it on whatever was free. Now it asks how long the suite takes on the threads that are free. If that is 10 seconds or more, the suite waits for a run that ends soon when that gets it done sooner, and up to a second when nobody knows. A suite that ends within 10 seconds on what is free still starts at once.
- **A run whose targets all have a `timeout` of 10 minutes or less also waits for a run that ends soon.** It never did, so with `timeout = "5m"` a suite could start on one thread and stay there, while six were about to be free. It now waits for at most half of its longest `timeout`, so it still starts in time. No run waits any more for one that ends only after its own wait is over.
- **A run that started on few threads grows to as many as it would have started on.** On 8 cores and 32 GiB, a run that starts alone gets 6 threads and about 17 GB. One that started on a single thread got the same memory when the other runs had ended, but only 4 threads, because each later thread had to bring the full 4 GB of the plan. Now it gets 6 too. As at a start, each of its test cases counts with at most a thread's part of the memory, so no more of them run than the memory holds.
- **The threads that a run gives back are free for the next run at once.** A run gives threads back when the targets that it still has cannot use them. fastgate looks at how busy the cores were over the last second, so it still counted what the run had used on them. A run that waited then started up to a second later, and often on fewer threads than were free, which it could keep to its end. The same holds for the last moment of a run: between the end of its last program and the end of the run, its load no longer counts as other programs' load. The next run could start on 3 threads there while 6 were about to be free.
- **An edit of an ignored file could go unseen by the target that does another target's work.** This is about a file that Git ignores in the boundary of a target with `covered-by`, of a `parts` target, or of a target with `reaches`, where the other target has a boundary of its own. Only the boundary of the target itself counted, so a plain `fastgate run` could stay green from its old pass while a fresh run was red. Now these files count for both by the same rules. What `ignore`, `.fastignore` or the `outputs` of a step leave out for the one is left out for the other too. On an older version, name the file in the `reads` of the target that does the work.
- **A tool that does not answer no longer stops the targets that share a step.** When `bun --version` or another such question failed or took too long, those targets did not run, and the run ended with exit 3 and "incomplete evidence during shared preparation" (`FG6025`). Now they start after the step as a target alone does. Only the one that needs the tool stores no pass, and `FG4026` says why.
- A warning on what a pass counts, such as `FG4026`, no longer stands twice in the report of a run with several targets.
- What a pass counts is kept in a file for each target and checkout. The files of checkouts that are gone stayed for ever. They now go after a month.
- **The queue's folder of ended runs no longer grows without end.** fastgate removed at most 512 of its files in an hour, so on a machine that ends more runs than that, `~/.fastgate/queue/v5/retired/` held tens of thousands. Now each start of a run removes more than it adds, until only a week and at most the newest 10,000 are left. A folder of 75,000 files is down to that after about 130 starts, and no start waits for it. A run also leaves one file there and no longer two.
- **What another run left in memory no longer takes a run's result away.** A run that was done could end with exit 3 and "private RAM temporary space could not be cleaned" (`FG8011`), because something else still wrote in its temporary folder. `lint --json` and `typecheck --json` could end with exit 3 and "contradicts the admitted base or the exit", because an older run's folder could not be removed. Now both are one line on stderr, the result stands, and the next run tries again to remove the folder. When the report of a lint or a type check really does not fit, the message names each field that is wrong, with both values, and the first lines that the check wrote to stderr.
- **A file that one target makes no longer stops another one behind the same step.** When the command of a target made a file or a folder that Git ignores, the targets that waited for a shared step could not start, and the run ended with exit 3 (`FG6025`). Now they start. They keep their pass when each step names its `inputs` and none of them names the file. Otherwise they run without a stored pass, `fastgate why` names the file, and `FG6046` warns when a step may have read or made it. A file that Git lists, one that a step names and an installed package still stop them.
- `FG6025` no longer names files beside the one that stopped the target.
- **A narrowed Rust run no longer ends with exit 3 when Cargo answers slowly.** `run --changed` and `gate` ask Cargo which packages an edit reaches. Each process of the run asked again and gave Cargo 5 seconds. On a busy machine one of them got the answer and the next one did not, and the run ended with "could not verify the coordinator's execution recipe" (`FG6024`). Now Cargo has 60 seconds, as every other tool that fastgate asks. When it gives no answer in that time, no later process of the run asks again, and the target runs with all its packages.
- **`run --changed` and `gate` no longer pass over an edit that only another target names.** A plain `fastgate run` always found such an edit. A run of what changed ended green, with nothing started for it, in these cases:
  - A target has `covered-by` and `selection = "opt-in"`, and a file of its boundary or its `reads` changed. No name was needed for this one, so it could happen in the gate. Now the targets of its `covered-by` run.
  - You typed the name of a target that covers another one, or of a single part of a `parts` target, and the file belongs to the other one or to the `parts` target. Now the target that you named runs.
  - A Rust file of one package changed in the same edit as a file that only a covered target names. The Rust target that covers it then ran that package alone. Now it runs whole. For a file that only a `parts` target names, this is so since 0.7.4.
  - The file lies behind a new link that `ignore-untracked` leaves out, or behind a link in a folder that the boundary leaves out while the target counts every file there.

  `fastgate plan` and `why` say the same as the run.
- **A part keeps its pass when it writes a file that the `rewrites` of its `parts` target name.** Before, only the part's own `rewrites` or its boundary's counted, so the part ran again each time.

## 0.7.4

Fixed

- **`fastgate gate` and `run --changed` no longer pass over a test whose data file only a `parts` target names.** It took three things at once: a target with `runner = "parts"` names a file in its `reads`, none of its parts names it, and one change held both that file and a Rust file of another package. The run then built and tested only the packages that the Rust file reaches, so a test that reads the data file did not run, and the gate could end green where a plain run was red. This is so since 0.3.0. Now such a file counts for each Rust part, as it already did for the stored passes, and the part runs whole. On an older version, name the file in the `reads` of the Rust part too, or run `fastgate gate --all`. A plain `fastgate run` always found it.

## 0.7.3

Added

- **Each run records what its results rest on,** for the comparisons of runs that later versions make: which targets, parts, linters and type checks did the same work on the same files, how each was built, what the filter asked for, and when the first red result was sure. The JSON report shows it as `proof`. What fastgate does not know is `null` there, and never left out.
- **A run that you stopped keeps which tests it had and which of them did not pass.** Before, only its times and its reason were kept. Its tests still count for no average.
- Each run records the scripts that ran for it with their start and time, which target needed which, how long it waited for a free build folder, and which files that Git tracks were saved since the last run in the checkout.
- The JSON report says when each step started (`steps[].started_ms`).

An older fastgate can still open the store, and the runs that it writes have none of this.

Changed

- **mise is asked far less.** After a fresh run, fastgate asked `mise which` for each program that a target can start, and every target of a run asked again. Now one answer counts for later runs too, as long as mise's own program, its folders, its tools with their versions, its variables and the folder it is asked from stay the same, and for at most a month. When any of them changes, mise is asked again.
- **rustup is asked once for all programs of a toolchain,** and no longer for `cargo` and `rustc` apart: they lie in one folder.
- **A `wrap` that never answers is waited for once in a run.** fastgate asks a target's `wrap` what it changes and gives it 60 seconds. Before, the start of the run, its coordinator and the target's worker each waited that long, and the first two waits held back every other target. A `wrap` that fails at once is still asked again, and so is every `wrap` after a target's steps and in the next run.
- **A green run says in its normal output which tool or `wrap` gave no answer** (`FG4026`), once for all targets, with what to do, and whether each run waits for it. Before, only the JSON report and the run's log had it.

Fixed

- **A changed `[wrappers]` entry of mise no longer keeps an old pass** when it stands in a `mise.toml` above the project or in the user's config. Where such an entry puts another program in place of a command, every config file that mise reads now counts. What the wrapper's own program does is not followed, so each run names the wrapper once (`FG4027`).
- **A changed variable of mise's `[env]` no longer keeps an old pass** when a tool starts through mise's shims. A shim sets these variables only inside itself, so an edit in `mise.local.toml`, in a `mise.toml` above the project, in the user's config or in a file that `_.file` names went unseen. Now mise is asked which variables it sets, once for each folder and environment, and only in a project where one of its config files can set some. The pass keeps one keyed digest and no value. The first run after the update starts such targets again. A mise older than 2024.10.8 cannot list its config files, so it is asked for its variables in every project.
- Both also hold for a mise whose file has another name than `mise`, such as a downloaded `mise-v2026.12.15-linux-x64` with a link `mise` to it. fastgate knew mise only by the name of the file.
- **Another version of a tool in mise no longer keeps an old pass** when the target starts its tools through mise's shims. mise sets variables by the version of a tool, such as `JAVA_HOME` or `MIX_HOME`, with no line in a config file that says so. Now the version of each tool that mise uses in the folder counts, also when `java = "21"` moves to a newer 21. So an update of any of them runs such a target once more. fastgate asks mise nothing more for this, but for its variables where one of its config files names `rust`.
- **A red test of a command that writes its own JUnit report is named again.** CTest writes `fail` for it, Ginkgo writes `timedout`, `panicked`, `interrupted` and `pending`, and behave writes `hook_error` and `untested`. fastgate did not know these words, so it took the whole report for a broken one: FG6021 and exit 3, without the name of the test. Now the test is red with its name, and the run ends with exit 1.
- **A CTest test that failed no longer keeps the pass of its program.** After a failure under `--no-cache`, `--filter` or `--case`, or in the check of the target's own pass, the next run could answer the test from its older pass. Now every failure ends every pass of the test, whichever way the run was asked for, and so does a pass at a second try or over the budget.
- **A CTest test without a result no longer keeps the pass of its program either.** When the target's time limit ended CTest, or CTest crashed, the test that hung had no result, and the next run could answer it from its older pass and end green.
- **A CTest program runs again when the target's `wrap` sets another variable,** such as one of `mise exec` or of a script of your own. The target ran again before too, but its programs then answered from their own passes. A program's pass now rests on everything beside the files that the target's pass rests on.
- An older fastgate on the same home no longer takes the pass of a CTest program that was red in this version. The passes of the programs lie in a new folder for that, so each program runs once after the update.
- A failure now ends the target's pass also when a file that is checked beside the pass was edited since, such as an ignored file that a test opened or a header outside the checkout. The file can have been the old one while the test ran. So after a failure and an undo of such an edit, the target runs once more.
- A pass can no longer be stored or reused at the very moment in which another run of the target ends red.
- When another run stores a target's pass anew at the moment in which a run looks at it, the run no longer mixes the two. It runs the target.
- **A systemd that does not answer no longer holds a run for the time limit of its first target,** an hour by default. The run now ends after 20 seconds with exit 3 and names what systemd did not make. A target's own part of the machine had this limit already.
- **A build no longer stops the targets that wait for a shared step.** In a new checkout, and again after each edit, Cargo wrote its programs into `target/` while other targets waited behind a step. Their check just before the start saw that something had changed, so they could not run (`FG6025`), and the run ended with exit 3. What the build tools of a run's other targets write in their own folders now stops no target. A file there that a step names in its `inputs` still does.
- **Such a build no longer makes the steps run twice,** when each step names its `inputs` and none of them names a file that was built. A step that names none may have read the older program: it runs once more as before, and a program that is built again after the steps costs the target its pass and gives the warning `FG6046`.
- fastgate makes Cargo's build folder before the first build. It now leaves the mark in it that Cargo leaves in a folder of its own (`CACHEDIR.TAG`), so backup tools and other checks take it for a cache.
- **A pass no longer outlives a program that Cargo built again when Cargo compiles in a folder of its own.** With `build.build-dir`, or with `CARGO_CACHE_RUSTC_INFO=0`, `target/` has no `.rustc_info.json`. fastgate then took it for a cache, and a test that starts `target/debug/app` was answered by its pass on the older program. fastgate now knows a folder of Cargo by the tag that Cargo leaves in it too.
- **A gate is green only when all its parts read the same files.** An edit from another program could slip in while a rung was answered from stored passes, between two rungs, or during the tests, so lint had passed one state of the checkout and the tests another. The gate now looks at the whole checkout before it starts, before the tests and at its end. When a file that a part read has changed, it ends with exit 3 and names the file, the part and the time (`FG9013`). A test that writes other bytes into a file that Git tracks and that the test reads also ends the gate so: name the file in the target's `rewrites`, or in the `outputs` of the step that writes it.
- The same holds for a file that a target's `reads` spells out by its path and that Git ignores or does not track, such as a local settings file. If the gate's own programs write such a file, name it in the target's `rewrites` or in the step's `outputs`. A glob or a folder in `reads` says nothing here, because tests write their reports there.
- **A pass that ended while a gate or a run waited in the queue no longer answers a target.** When the same test failed in another worktree over the same files during the wait, or an ignored file that it reads changed, the waiting gate could still count the pass that it had found before. It now asks for its passes once more when its turn comes.
- **An edit while a gate waits in the queue no longer ends it.** It chooses its work again from the files as they are then, and keeps its place. Before, it waited for its turn and then ended with exit 3.
- An edit to a file that no part of a gate reads no longer stops a gate that stored passes answer.
- A run no longer ends with exit 3 and "did not acknowledge startup in time" (`FG8011`) when its command started in time and only fastgate itself was held up, such as on a very full machine.
- **A large run that has waited for 10 minutes (`[reserve] starve-after`) is no longer passed by smaller, newer ones while fastgate's own runs fill the memory.** fastgate took the memory that its runs used for memory that never comes free. So it kept no room for the large run, which could wait for as long as small ones kept coming. Memory that other programs use still counts as gone, so a run that can never start holds up no other.
- **A removal that the store refuses now leaves the project whole.** When a newer fastgate had added to the store, `fastgate projects remove --apply` and the daily removal of old temporary projects first moved the project's logs, passes and builds away and only then stopped (`FG5011`), so the project stayed half removed. Now the store is asked first. fastgate 0.7.1 and 0.7.2 still do this on a home that 0.7.3 has used: update them, and the next removal by 0.7.3 finishes what they left.
- `fastgate explain FG5011` now also says what is true for such a removal: nothing was removed, and runs go on as before. Before, it said only that this fastgate cannot use the store.
- **A suite that is stopped because another target failed can finish its clean-up.** On Linux, fastgate also sent `SIGTERM` to the programs that the clean-up itself started, such as a `docker rm` or an `mv` in a shell's `trap`. They ended at once, and the clean-up stayed half done. Now only what ran when the stop began is asked to end, and a clean-up has its 10 seconds.
- A process is asked to end before those it started, also when the system's process IDs have begun again from the start. Before, a shell could see its child end first and leave without its clean-up.
- A gate over Rust code asks Cargo for its package graph once for lint and typecheck. Before, it asked up to three times.

## 0.7.2

Changed

- **A run's details end with its time line and the table under it,** for every run that ended, also one of a single target. The first bar is the whole run with its parts, and each target stands under it on the same scale. The table has each target's threads, wait, build and test times, memory and what it wrote. It replaces "Where the time went" and the list of targets, and the page of a run shows the same.
- **"Why it failed" has a named row for each thing:** the result, how many tests failed, passed, were skipped or did not run, then the target, the test or the step, the reason and the place in the code. "Why it could not run" and "How far it got" have the same form. A run says only what it recorded, and the mouse over a count says what is in it.
- The facts at the top of a run's details stand in groups: what names the run, where it ran, what only some runs have, and its time with how much it reused. They are the same on Now and on Runs.
- In every details panel, a dividing line holds its title and nothing else. The copy and open buttons stand behind the command or the text they belong to.
- On the page of a run, the waiting, the start and the end of a run no longer have lines of their own: they are parts of the bar of the whole run, however short they were. More targets fit in the same room.
- A running run of one target shows the line of that target in its details, as a run of several does.
- The busy threads of a run are one number everywhere, counted over the time in which it built and tested. The table on the page of a run counted its waiting too, so it showed fewer.
- **The time left of a run is its usual time less the time so far, and "unknown" once that is over.** Before, `fastgate run` took the pace of the tests that had ended, so one hanging test at the end showed `229ms left`, then `857ms left`, for as long as it hung. The live view goes by the same rule and says how far the run is over its usual time.
- When a target's writes were not counted, the mouse over its row says why, and what turns the counting on.
- **rustfmt checks a large project on all its cores.** rustfmt itself uses one thread, so one call over 2,900 files kept the rest of the machine idle. A `rustfmt` unit now splits its files into batches of 50 or more and runs one for each thread it has. The report stays the same.
- `threads` in `[format]` or `[rust]` now also limits a `rustfmt` unit. Before, it had no effect there.
- **Choosing what to run is faster in projects with many targets.** The globs of a boundary are compiled once and no longer for each target that uses it.
- **A run starts a target again itself when its pass no longer holds at the end.** A target can be answered by its last pass while another one builds the program that this pass rests on. The run then ended with `FG6036` and exit 3, and you had to run again. Now it starts that target once at the end, and that result counts. A run with a red target still ends as before, and starts nothing again.

Fixed

- The PostgreSQL and Docker recipes now say that a server was killed for memory right after the kill. They asked Docker, which can hear of it later than the test does. They now read the kernel's own count. A PostgreSQL server that is kept between runs says it too when it lives on, and only of the runs it served at that moment. Copy `postgres.sh` or `docker.sh` from the skill again to get it.
- The check of a stored pass by a second run no longer takes a pass away because a case's name moved by itself, such as `test[{'b', 'a'}]` for a set or `<object at 0x7f…>`. Any other part of a name still counts, such as a plain number `0xdeadbeef`. A case that is missing, new or red still ends the pass.
- A lint or type check no longer ends with `FG9013` when another command makes a folder that Git ignores, such as `logs/`, at the same moment. The folder still counts when it holds something for a tool of the check, such as a source file, a type stub, a config or a package, and so does every folder that was there before.
- **A run works in a plain container, and for an account that never logged in.** Such an account has no runtime folder (`/run/user/<uid>`), so every run exited 3 with "private scratch could not be prepared". Its private files now go to the machine's memory disk, `/dev/shm` or a `/tmp` in RAM, in a folder that only the account can enter. A folder there that is a link or open to others is refused.
- FG5008 for a linked folder in fastgate's home, such as `cache`, names the two ways to keep it on another disk.
- When a test ends pytest itself, for example with `pytest.exit()`, the report says that the tool stopped early and names the test. Before, it said that the results could not be read. The target could not pass before either.
- The skill no longer says that two clones with the same `[general] id` share passes: they share only the limits of `[share]`. It now names the checkout's own path among the things a reused pass does not see.

## 0.7.1

Added

- **`fastgate analyze` says where the time of your runs went:** core time, the time to the verdict, what was waited, built and tested, and the targets and runs that cost the most. `fastgate analyze run <ID>` tells why one run took that long or failed. Both read another machine's export with `--from <zip>`.
- **`fastgate analyze compare` says whether something got faster:** this week against the week before, one version of fastgate against another (`--fastgate 0.6.2 0.7.0`), or two runs by their IDs. It holds only like against like, keeps core time and threads used apart, and says "no clear difference" for few runs or a difference inside the usual spread.
- **`fastgate analyze` ends with what is worth doing:** at most five findings, the most hours first. Examples are a target that sets the end of most runs, waiting for threads, the same red cause again and again, and a target that takes longer for each case. Each has its hours, the evidence, how sure it is and the command that shows more, and says when an earlier finding counts the same hours.
- **`fastgate improve` shows how much time each open suggestion can win** in the runs of the last 7 days, by the same rules, and lists the most first.
- **`fastgate analyze trend <target>`** shows a target's times per day and per version of fastgate, and the days on which they changed.
- **Each run records how long a target waited for others** and ran nothing itself, such as for a build that serves it too, a test slot or memory (`others_wait_ms`), and its wait for the test database. `fastgate analyze trend` and `compare` take that wait off a target's time, so a busy run no longer makes a target look slower. Runs of an older fastgate did not record it, so there the answer says `can be a wait`.
- **`fastgate analyze reuse` says why your tests ran again:** how often an earlier pass answered for a test target or for a unit of a gate's lint, typecheck and check, and for the others the reason with the time and the core time it took, such as `changed: files, tools`. The runs that chose some of the cases stand apart, with how many of them repeated a green command. Each run records the reason from now on, so it is also there when the run's report is gone, in an export, and in what `fastgate analyze` finds worth doing. A changed file that Git tracks is not named.
- **Each gate records its lint, typecheck and check units:** which ones an earlier pass answered, how long the others took and why they ran. `fastgate analyze run <ID>` lists them.
- **Each run records how many uncommitted files it had,** so a clean checkout is no longer the same as "nobody looked", and `fastgate analyze` finds green commands that ran again in one.
- **`fastgate analyze run <ID>` names the runs that a run waited behind,** those that had been granted threads while it was in line, of any project. It works for the runs that are kept already.
- **Three more views of many runs:** `fastgate analyze time` splits the time by day, or with `--by` by project, target, command, worktree, starter, agent session or hour of the day, with the core time and the bytes written. `fastgate analyze machine` shows what the runs waited for, how many were at work at once, and how much of their memory their targets held. `fastgate analyze failures` lists each red cause once with its runs, and the targets that were red and green in one state. A sum with less than half of its parts recorded reads `unknown`, with how many are.
- **Each run has a short ID,** twelve hexadecimal characters. The live view shows it in a run's details with a copy sign, and `why --run` and `report draft --run` take it.
- **`fastgate tui --last-page` opens the live view where you left it:** the page, its tab, the time range, the project, the search and the open run. This also works after its terminal was closed. `fastgate` and `fastgate tui` still open on Now.
- **`fastgate projects` lists what fastgate keeps of each project,** with its folder, last run and size, and `fastgate projects remove` removes it: by name, or all with `--temporary`, `--gone` or `--unused 30d`. It shows first what would go, and removes only with `--apply`. A project's own folder is never touched, and a project in use stays.
- **The live view hides the projects in temporary folders,** such as those of trials and tests, from every list and sum, and says how many it hides. `P`, or a click on that number, shows them. A run that is active now is always shown.
- **The live view's page Global lists the projects and removes the ones you choose.** Space or a click chooses one, `a` every temporary one, and `X` shows what a removal takes. Only a yes there removes it, with the same code as the command.
- **Suggestions and failure causes name the run and the fastgate version** that first and last showed them.
- A start that waits over a second for disk, memory or memory pressure says so, with its cause and numbers, in the progress, the log, the report (`start_wait`) and `fastgate queue`. The wait no longer counts as test time or against a timeout.
- **What is off on the live view's page Global can be turned on there:** `f` on its row, Enter in its box or a click on its button runs the command it names. The view steps aside, and the command shows its change and asks its question, and `sudo` asks for the password; then the view comes back and reads the row again. The view passes on what you type and keeps none of it. The command ends with the view, and Ctrl-C ends it at any question. A change that needs a new login says so. `fastgate doctor` and the page now also say what is missing without the write counter: most runs show `not recorded` for what they wrote.
- **A run that waits for threads says when other programs take them:** `it needs 1 thread and 0 are free; other programs use 30 of 32 cores, fastgate's runs 2`. Before, it named only the threads, so the runs beside it looked at fault. The progress, `fastgate queue`, the live view and `fastgate analyze` show it, and no start time is guessed from the end of other runs then.

Changed

- **A run with `--filter` or `--case` answers from an earlier pass when nothing that the target reads changed.** Before, it always ran, also when the same command had just been green. Now the last pass of the whole target answers for the cases it holds, or an earlier green run of the same filter does. The files, settings and tools are compared as for a whole target, and a red case ends every pass over the same files.
  - A green run of some cases never counts for the whole target or for another filter.
  - The run says `reused from the last pass, nothing ran, --no-cache runs fresh`, also in `--json` as `reused.says`. Add `--no-cache` when you look for a flaky test, because a reused answer starts none.
  - Some filters are answered only by an earlier run of the same filter: those that take a pytest or .NET case by its parameters, a Rust doctest named with `--case`, a case that Vitest, Jest or Bun skipped, or one that they know only by its file or project, and those on a Rust target with a `filter` of its own.
  - A pass from an older version does not hold the names of its cases, so the first run after the update runs once more.
  - `fastgate analyze reuse` and the live view no longer say that such a run reuses nothing. They still say it of a run by an older version.
- **The live view's side menu has two new headings:** Resources, with Speed, Disk, Activity and Remote CI, and Analytics, with Analytics, Improve, Vulnerable, AI slop guard and Code quality. The keys 1 to 9 open the same pages as before. On a terminal with fewer than 45 rows, the machine at the foot of the menu shows its numbers without the bars.
- **The live view's page Analytics is called Activity now,** because it shows who runs fastgate, how often and what. Its key is still 6, and its tab Activity is called Calendar. The name Analytics is now a page of its own, which will show where the time went and why. That page and the new page Code quality say what they will show, and are coming soon.
- The live view's page Slop guard is called AI slop guard.
- **What is kept of a project in a temporary folder goes by itself** seven days after its last run. Other projects keep their records as before.
- **A run's details start with its run ID** and the copy sign, also in a small panel, and show the fastgate version it ran with.
- **The live view shows the cores that a run uses and its share as two numbers,** in columns `Cores` and `Share`. Before, `8.8 of 8` in one column read like a fault. The share is how many threads, such as tests, the run may start at once. It is no hard limit, because a test can start programs of its own. The details say what the share is of, and why it is no larger: other runs hold the rest, the run asked for no more, or no more were free when it started.
- **A run with `--filter` or `--case` is held against the runs with the same filter.** The live view and the run's own progress showed the usual time and the number of tests of the whole target, such as `~9m 17s` for a run of 30 seconds. Now they show those of the same filter, or say that they are not known yet. The details show the filter.
- **Why a run failed is a part of its own, the last of its details,** on Now and on Runs: how much failed, the whole reason, and the place in the code on its own line. A run that could not run or was stopped has it in yellow. The page of a failed run has `Run it again` in a box of its own, as that of a run that passed.
- **Unchanged Rust and Go runs answer sooner.** To find what doctests read, fastgate parses each Rust source once and several at a time. It asks for Go's list of packages once instead of twice in more projects: also with a `go.work`, with embedded files, and with ignored folders that `.fastignore` names.
- **After an edit to code that many tests import, Vitest and Jest start the longest test files early again.** The files nearest the change and the longest ones now take turns. Before, all near files came first, and a long file could start last and hold up the run. In a first run, when no times are known, the near files still come first.
- **An unchanged run with mise or rustup uses less core time.** To know which program a command would start, fastgate asked `mise which` once for every program and rustup twice for each. Now a run asks each question once before its commands, and mise only for its folders. A run that stores a pass still asks mise for every program after its commands. When one answer is not what mise's folders say, it stores no pass and tells which. So with a mise that finds programs in another way, every run is a fresh one.
- A disk that falls below its floor no longer stops a run that has started. The run warns once (`FG8036`) and goes on, down to a last 1 % or 512 MiB, where it starts nothing more (`FG8037`). New runs do not wait for a low disk. They stop at once with exit 3 and name the disk.
- While cores are idle, a run starts more Rust cases than it has threads, as far as its memory goes (Linux with systemd). `threads` sets the most.
- On Linux, a run keeps the list of its running Rust cases in memory. It wrote that list to the disk twice for each case, so on a busy disk many short cases waited for each other.
- **A Rust build that started on few threads gets wider while it runs, on Linux.** When a run starts on one thread because others hold the rest, its build now takes the threads that they give back, as its test cases do. Before, it kept its one compiler job to the end. When the run gives threads back, the build gives back each job that no compiler uses. `CARGO_BUILD_JOBS` in a target's `env` stays the most. A job count or a jobserver that `wrap` sets stays as it is, and a build behind a `wrap` that leads to a container or another machine keeps its jobs. The report has `compiler_jobs`: the jobs a build started with and the most it had. Doctests, lint and typecheck keep the count they start with.
- A pytest suite with a range of copies starts on the threads that are free, at least half of what it could use.
- **Memory that a run already uses counts once when the next run asks to start, on Linux with systemd.** The machine's free memory leaves out what running programs hold, and fastgate took their whole grants off it as well. So a run could wait for memory that was free. Now only what the others may still take is kept for them. What fastgate may give out in all stays the same, and so does each run's own limit.
- `in_run_queue_reason` can also be `memory` or `copies`.
- The suggestions "Investigate the slowdown" (`FG6914`) and `FG6915` no longer count what a target waited for others. They need three to five runs with 0.7.1 before they speak again.
- `broker_wait_ms` counts cases that wait for the test database at the same time once.
- A run borrows free memory while cores are idle, starts more cases with it, and gives it back when another run waits. An older fastgate that is started inside such a run can end with exit 3: update it too.
- **The build folders that nobody needs go by themselves.** A lint, a typecheck or a CMake build keeps its builds in fastgate's own folder, one for each checkout, and they stayed for ever, up to many gigabytes for each checkout that was gone. Once a day, after an answer, fastgate now removes those of checkouts that are gone, and those that nobody used for 30 days. One line says how many and their size. A run that a full disk would stop does it first.
  - `fastgate cache status` and `fastgate cache prune` list these folders with their checkouts. `[retention] old-builds-after-days = 0` turns the removal off.
  - When it is not sure, a folder stays. A drive that is not mounted or a network share does not make a checkout gone, and a container and its host never judge each other's checkouts. The 30 days count only when two looks, at least a day apart, find the folder unused, so a wrong clock removes nothing.
  - The folders of older versions do not name their checkout, so they go after 30 days without use, and never while a program uses a file in them.
- Test cases with their own database copy wait far less for each other while the copies are made and dropped.
- The end of a run with many database copies is faster, because all secrets are searched for at once.
- **No half minute at the end of some runs.** Each Rust or Python test left an empty folder in the logs, and about once an hour the end of a run looked into all of them: about 30 seconds after a run of 9,600 tests on a slow disk. A test's folder now goes with the test unless something is in it. The first look after the update removes the old ones.
- **A Rust crate that two targets test is compiled once.** A target that names its kinds, such as `lib = true`, run together with one that tests the same package with Cargo's defaults, used to compile the crate and what it depends on a second time with other features. Both now share one build.

Fixed

- **A Rust target that names its tests, such as `lib = true`, no longer answers from a pass of another build.** Beside targets that test the same package, it takes its tests from their shared build, where another target's features can reach it. Alone, it builds only its own packages. A pass of one build answered a run of the other, so a test that needs a feature on or off could read as passed. Now each build has its own pass, for whole targets and with `--filter`. Run with only one of several such targets, it now runs each time, unless `[rust.test] one-target` is `"group"` or `"alone"`. Other Rust targets reuse as before.
- **A pass no longer describes a file that its step did not see.** When several targets ran one after another behind one step, and somebody edited a file while the step or an earlier target ran, a later target could store a pass for the new file although the step had read the old one. Now it stores none, and the next run starts it again. That holds for a file Git ignores too, when a step names it in its `inputs`, also beside a step that names none.
- **A run says when a result may not fit the files** (`FG6046`): one warning that names a file which changed after a step may have read it, before the targets that need the step started.
- **Two targets behind a step that writes one of their files again no longer end every run with exit 3** (`FG6025`), also when the file holds the same bytes. They run, and the note names the file. They keep no pass until the step leaves the file alone or names it in `outputs`, as one such target always did. If Git ignores the file and no step names it in `inputs`, the pass is kept.
- **A tracked file in a step's `outputs` is watched while a target runs.** When another program changed such a file and put it back during the target, the target kept a pass although it may have read the other content. The `outputs` now excuse only what is written while the steps run. A target that writes such a file itself names it in `rewrites`.
- **A lint, format, typecheck or check unit that an edit in its own boundary does not start is named now** (`FG9021`). A unit with its own `follows` runs only for the names in that list, so the gate could pass without a word although the unit would fail. It still does not run, and `gate`, `lint`, `typecheck` and `plan` say so and name the entry to add.
- **A part that two chosen targets run keeps its pass.** It ran for both and stored nothing, so every `--changed` run chose both targets again. Now one pass answers for both when they need the same steps. Red for one of them in a run is red: that run stores no pass of the part.
- **A tracked link to a folder outside the checkout costs only the targets that reach it their passes.** One such link anywhere in the checkout made every test target run again in each run. A target whose boundary, `reads` and steps do not lead to the link now keeps its pass. The same holds for a Git repository of its own inside the checkout.
- **The lock files of ended test databases go.** fastgate left a few in `/tmp/fast-gate-db-admission-<uid>` for each PostgreSQL server it started, tens of thousands after some days. Now, when a server stops, the files of every port without a server are removed.
- **On Linux, tests can put a socket into their temporary folder again.** Its path had 78 characters, and a socket's path may have about 100 in all, so .NET projects on the new test platform ended with exit 3 and `FG6021`. The path is 28 characters shorter now.
- **A Ruff unit reads the debug notes of every Ruff release.** With Ruff 0.17.7, a project with `requires-python` and no `[tool.ruff]` ended with exit 3 and `FG9004`, because one note had new words. fastgate now reads only the files that Ruff names and their count, which must match.
- **A warning of uv no longer stops a lint or typecheck unit** with `launcher = ["uv", "run"]`. uv writes one for a project without `requires-python`, for example, and the unit ended with exit 3 and `FG9003`.
- **The live view no longer crashes on the page Global** when the settings could not be read, or came later than the choices of `fastgate setup`.
- **A target keeps its pass while another run cleans the stored passes.** When fastgate deleted passes, after files had moved in a run or to stay under the size limit, every target that looked for its pass in that moment ran again, with the note that the cache was disabled. Now it waits a few milliseconds.
- **The first run on a new machine stores its passes.** fastgate asked `cargo`, `bun` and other tools for their version in another way than it then started them: without the target's `wrap`, and for Bun without `CI=true`. In a checkout that mise did not trust yet, the question failed and the tests still ran, so no pass was stored, for Bun not even later. A tool that mise had yet to install gave no answer either. Now fastgate asks the tool as the runner starts it, and a run installs a missing tool before it asks.
- **A target or step with a `wrap` runs again when the `wrap` sets something else:** another version of a tool, another compiler, search path, flag, umask or argument. Before, an old pass could be reused, because its key saw only what `PATH` shows without the `wrap`. A `wrap` that leads to another folder, a container, another machine or another user keeps no pass now, and `FG4026` says so once.
- **When a tool does not say its version, the run says so once** (`FG4026`), with the tool's name and what it printed. Before, only the target's note said why no pass was stored.
- **An export keeps which failures share a cause,** and the names of its columns.
- `fastgate config explain` and an unknown-key error now name the key that took an older key's place, and `fastgate setup` reads and replaces every older key.
- A target that did not run shows `!` in the summary of a run, as in the live view.
- A question that a program asks without a line break now shows at once under `fastgate queue exec` when its two outputs share one pipe.
- A run that gives threads back starts no extra test case from an older reading, and an extra case then counts its full memory.
- **With Vitest 3, a test file that crashes or does not load is red.** Such a run ended with exit 3 and named no file, or left the file out of the failures. Vitest 4 and 5 were right already.
- **`FG6038` names every file at once.** It named the first file that a run read and changed, so each new line in `rewrites` led to the next file. The one line it prints now holds all of them, and the files the run put back too.
- **A queue's folder in RAM goes with its last run.** The empty folder stayed in `/tmp/.fastgate-<uid>` before.
- On a full and busy PostgreSQL server, a case with its own copy is no longer refused with "too many connections" by a connection of fastgate's own.

## 0.7.0

fastgate's code is simpler inside, and the clean-up found several ways in which a run could answer green from an old pass. This release closes the ones below.

Changed: read this before you update

- **Some targets run once more after the update, then reuse again:**
  - CMake and Go targets, and Rust targets with a runner, a wrapper or `CARGO_BUILD_JOBS` in their `env`;
  - every part of a target with `parts`, a target that covers another, one that a `[[rule]]` gives files to, and a check with `follows`;
  - a target behind an ignored link in a linked folder, or whose command or step starts a script in an ignored folder or outside its boundary.
  - Every target runs once if an `ignore` rule or `.fastignore` names a file that all of them count, such as a `.gitignore`.
- **A file that an `ignore` rule or `.fastignore` leaves out no longer counts in any pass,** also where a boundary includes it.
- **A step without `inputs` makes every ignored file in the checkout count, with every runner,** as it is right after the step. Before, such a target could reuse its pass after a file that the step reads had changed. Name the step's `inputs` to count only those. `cache.why` names the step and the line.

An old pass is no longer reused

- **`--changed` now chooses a target when a file that Git ignores was edited and the target's pass counts it.** Before, the target could be left out without a word: in a project with many ignored files, for a target with `parts`, for a pass that was reused from another checkout, for a file that the build compiles in, and for a file in an ordinary folder that `paths` reach.
- `--changed` also sees a package that was installed, updated or removed in a Python environment or in `node_modules`, and generated code that appears there.
- **A Python package of the checkout that is installed as editable now counts for each target whose boundary holds the folder of a `pyproject.toml` that names it,** such as `apps/a/**`. Before, an edit to a library of a uv workspace could reuse the old pass of a target in another folder, also in a plain run. A boundary that lists folders beside the file, such as `["src/**", "pyproject.toml"]`, still needs the library's boundary in `uses`.
- **A file that leads to a target now also counts in its pass, and the other way round,** for a `[[rule]]`, `reaches`, `parts`, `covered-by`, `follows`, links and ignored files. Before, `--changed` could pick the target and reuse an old pass, or leave out a target whose pass counts the file.
- Files behind a link inside a linked folder, or behind a link to the checkout's top, now count in a pass. `--changed` follows a tracked link to a file as well.
- A script that a command names in a folder Git ignores now counts on macOS and Windows too.
- A script that a command names by its whole path inside the checkout is followed like one named from the top.
- A Rust target that sets `CARGO_BUILD_JOBS` itself no longer reuses an old pass after a red `--no-cache` run.
- `fastgate run <go target> --changed` no longer lets a package rest on Go's saved result when an ignored file that another target's pass counts has moved.

Secrets

- **`fastgate export` no longer packs the files that a run hands its own workers.** During a run or after a killed one, they could show a value from the environment, from CMake's configure words, or from the command of a Cargo runner or compiler wrapper. fastgate now keeps only a digest of such values.
- The log of a target with `parts` hides the secrets of the whole config, and every log hides secrets added to a single launch.
- When two secrets overlap in the output of a database hook or `fastgate queue exec`, both are hidden in full. Before, the end of the second one could be printed.

Runs and the queue

- **When a test, a target's command or a database hook leaves a process running, fastgate says so.** The report, the log and `--json` (`failures[].left_running`, `targets[].left_running`) name the process, how long fastgate waited for it, and whether fastgate stopped it.
- Stopping a run, such as with Ctrl-C, no longer drops an older pass of a target that was running.
- A stored pass no longer depends on which other targets the same run asked for. Before, such a run could end with a false `FG6036` or run a target again.
- `run --changed` no longer ends with exit 3, "selected targets changed while the run waited", when many targets share an ignored file that was edited, or use the same resource.
- A failed pytest case is no longer lost when a database hook leaves a process running. Before, the report said "1 passed, 0 failures", with exit 3.
- A process that fastgate stopped no longer reads as a possible kill for memory.
- On a busy Linux machine, a run whose tests all passed no longer ends with exit 3 and "memory.events could not be read" when a finished job is cleaned up at that moment.
- **On Linux and macOS, an ignored folder that you may not open, such as a container's data folder, no longer ends a run or a lint check with exit 3,** and it no longer keeps a pass from being stored. Your tests may not open it either, so it counts by itself, and a file by its size and time. Only a glob that spells the folder out still needs to read it.
- On Linux, a run started inside a script that holds the checkout's lock no longer waits for that script for ever when a process between them ends at the wrong moment.
- A run started inside another run is recognised as part of it in a container where fastgate is process 1, and on a machine without systemd when a parent process ends at that moment. If fastgate cannot tell, it says so.
- A nested run whose outer run has ended is counted once, not twice. Without systemd slices, a run that idled and is busy again is charged for the threads it uses now.
- When another target stops the run, `next` and `not run:` also name a target whose parts were cut off.
- When a pass is not stored because a folder changed during the run, the warning no longer names a folder that the run's own shared step changed.

Live view

- The Runs page draws much faster on a machine with thousands of runs, and Enter answers on a running target.
- Analytics shows stopped runs and runs that could not run with the same signs and colours as the Runs page. The two were swapped.
- The Runs page no longer shows colour codes and control characters from a test's failure text.
- The detail of a run older than a week shows what the list has no room for, such as what the run wrote and reused.

Smaller changes

- Hiding secrets in a command's output is much faster when secrets are set. A database server start asks Docker about all its containers in one call. A Rust project with a reads table no longer asks Cargo for its full package graph when nothing needs it.
- `fastgate check` no longer says that a reads table narrows a Rust target. It asks you to name the files that a build script or proc macro reads outside the boundary.
- `plan --json` has the new reason `every-target`, for a file that every target counts.
- `config explain` names only the files that accept the key. `config migrate --global` replaces `clean-old-builds`, so its warning goes away.
- `fastgate report` no longer waits 90 seconds, and no longer says that the issue may exist, when `gh` created it but left a helper running.
- On macOS and Windows, a run's trace counts each command it starts once, not twice.

## 0.6.2

This release uses a machine with many cores better, and it ends a case in which fastgate could answer green from an old pass. fastgate's own full gate went from 752 to 450 s on a 64-core server.

Changed: read this before you update

- **Every target, lint and type check runs once in full after the update**, because 0.6.1 could keep a pass that a later run had proved wrong.
- **The Rust release that `rust-toolchain.toml` pins now wins over the shell's.** Before, `RUSTUP_TOOLCHAIN`, a `rustup override` or a version manager's shim could choose another one, and a gate could be green on a Rust that the project does not use. mise sets the variable in every shell when its global config names a Rust. FG6045 says once which release was set aside. Nothing changes for a project that pins no release, such as one with `channel = "stable"`.
  - **A CI matrix that sets `RUSTUP_TOOLCHAIN=beta` needs one line** in `fastgate.toml`, or every job tests the pinned release:

    ```toml
    [cache]
    pass-env = ["RUSTUP_TOOLCHAIN"]
    ```
  - For one target, name the release there: `env = { RUSTUP_TOOLCHAIN = "1.99.1" }`.
  - In a shell that sets `RUSTUP_TOOLCHAIN`, the tests get it with the pinned release in it, so Cargo in a temporary folder uses that release too.
  - A pinned release that is not installed now stops the run, and rustup names the command that installs it.
  - A target's `wrap`, such as `mise exec --`, can still choose another Rust. FG6045 says so when the words of the `wrap` name another release, or when the shell chose another one.
- **On Linux, a Rust target's `wrap` starts once for each case that runs at the same time, not before every case.** The cases of a package inherit the variables, folder, umask and limits that the wrap set. If your wrap does something that must be new for each case, such as making a temporary folder or taking a lock, move it to `case-wrap`. A wrap that does not end in `exec`, prints something, or runs the test inside itself, as `valgrind` does, still starts for each case.
- **`reads = ["**"]` no longer counts Git-ignored files that `.fastignore` names.** If a target needs such files, name their folder in its `reads`, as `logs/**` does. Before, a folder of logs could go over the limit of 50,000 ignored files, and the target ran in every gate. A line such as `!/vendor/kept/` keeps that folder also when Git ignores it.
- fastgate needs `busctl` on `PATH` instead of `systemd-run`, on Linux. Both come with systemd.

Speed

- **All test cases of a run share one pool of threads and memory**, whatever target they belong to. Before, each Rust target held some of the threads and lent those it did not use. A free thread now goes to the longest test that waits in the whole run, by its recorded time, after those that failed the last time. Doctests start once half of the threads they can use are free. On an 8-core server, a cold run of regex's four targets went from 83 to 44 s, and a run with everything built from 47 to 29 s.
- **Rust tests of a workspace with a macro crate of its own no longer run twice.** A Rust target's tests now start once its build has ended. Every Rust test also gets the folder of Rust's own libraries, as `cargo test` sets it.
- **A run takes the threads and the memory that other runs free while it runs**, also a run of one Rust target. Before, a focused run that started on one thread beside a full machine kept that one thread to its end. A run that would start on one or two threads waits up to 10 s for more; a run with `--filter` never does, and `fastgate queue` says why a run waits.
- **A run that starts beside idle runs takes the idle threads.** It measures the machine for 0.25 s when fastgate has no recent reading.
- **Lint and type checks of several runs no longer share the same cores.** Each check was held to the first cores of the machine, so two runs at once shared them while others stood idle.
- **Clippy units that check the code for different systems (`--target=<triple>`) run side by side**, each in a build folder of its own. After an edit, the typecheck rung of a gate took 7.8 s instead of 13.3 s on an 8-core server, over a workspace of 400 packages. The first check after the update builds these folders once, and the old `target/<triple>` folders are then unused.
- **Lint and typecheck run Clippy for several Cargo workspaces side by side.** In a project with four Rust workspaces, the lint rung of a cold gate went from 158 to 138 s on an 8-core server.
- A cold run always starts with the build that has the longest tests behind it, and a run of one Rust target builds with every compiler job that its memory pays for.
- **Each command costs systemd less**, on Linux: one call instead of a `systemd-run` program, fewer units, and no wait of 20 ms after the end. This counts most on a machine with many cores.

Memory

- **No run is held to 32 GiB any more.** Each thread brings 2 GiB, and only the machine's budget and the project's `[share] memory` limit a run. Above its first ask a run gets at most half of what is free, so a second one can start beside it.
- **A run that was stopped for memory no longer waits for twice as much.** It waits up to ten minutes (`[reserve] starve-after`), or half the target's `timeout` when that is less, and then starts on what is free, from three quarters of what it asks for. Fewer `threads` on the target now help it too.
- A run in a small container starts on what is free there. Before, it could wait until its time limit for memory that other programs in the container held.
- A run with containers waits until they fit beside its build. Before, it could start on too little and stop with FG8011.
- `fastgate db session` starts on a machine with less than 10 GiB.
- A run's own temporary folder may hold a quarter of the run's memory, also past 2 GiB. For Rust builds in RAM, `fastgate doctor` proposes up to a quarter of the machine's memory.
- While 0.6.1 and 0.6.2 run side by side, 0.6.1 can give away memory that a grown run was promised. If memory runs short, fastgate stops the newest run with FG8024 and exit 3, never a false red.

Reuse

- **A stored pass no longer outlives a run that went wrong.** Under `--no-cache`, `--filter`, `--case` or `--cache-shadow`, a target kept its older pass when it left a process running, lost its server, ran into its time cap on an over-full machine, needed a step that failed, or when fastgate was killed or stopped under it. The next run could then answer green. The same held for lint, type checks, gates and runs under `fastgate queue exec`.
- A test that fails after one of its input files changed ends the pass of the files it really read. A green run stores no pass when another run over the same files was red while it ran.
- **The first run in a new checkout says why it reuses nothing**, for example "the last run in `.worktrees/slot-3` differs in ignored files and the environment variable PATH". Later runs name every part that changed. `--json` adds `cache.compared_with`.
- **A gate says which target kept the others from their results of the last 24 hours** (`always_run_again` in `--json`).
- **Two agent sessions with different private folders on `PATH` share the passes of lint, format and typecheck units.** A unit whose program lies in such a folder now runs, and keeps no pass (FG9002).
- A Rust target reuses its pass when you undo an edit of a file that only the compiler named, such as a document behind `include_str!`.

Settings

- **A run that is alone can use every core**: `[reserve] idle-cores = "lend"` in the home's `fastgate.toml`. When a second run comes, the first goes down to its even part as its running tests end. The default stays `keep`.
- **Builds, tests and checks can give way to your other programs**: `[reserve] priority = "low"`. The default stays `normal`. On a desktop, take `lend` only together with `low`.
- The live view's Global page shows the recommended option on every row. `d` takes it for the row, and `D` takes all of them after it lists them. `fastgate setup` asks for the two new settings.
- Taking the recommended option now removes the key from the home's `fastgate.toml`, so a better default of a later release still arrives.

Fixes

- **A slow disk no longer ends a run** with "lock deadline elapsed". fastgate waits until the disk is done, and gives Docker 30 seconds to answer instead of 5.
- **On macOS and Windows, a run no longer starts on too few threads by chance.** fastgate's clock counted whole seconds there, so its look at the CPU, which takes a quarter of a second, often measured nothing.
- **A target that has ended is shown as ended at once.** Before, `fastgate queue` and the live view could show it as still building or running until the whole run ended, and the run's log could miss its last test and its end.
- A target that reaches its time limit is now always red. Before, it could end as "could not run" on a full machine.
- When systemd does not make a command's scope, the command ends as "could not run" after at most 20 seconds, with the reason. The wait never counts as the command's own time.
- A resource with `stop` or `release` can start its programs through the shims of mise, asdf or pyenv, or from an activated virtualenv. Before, it stopped with FG6024.
- `fastgate resources status` and `gc` name what another fastgate home left, with the command that ends it.
- A Python environment at `.env/`, or a link named `.env`, no longer stops lint and typecheck (FG9013).
- On macOS and Windows, Clippy and rustfmt units find a toolchain pinned as a plain release, such as `1.100.0`. On Windows, Clippy also needs the right to make symbolic links, which Developer Mode gives.
- Clippy shares the folder of the tests only when both build with the same compiler. Before, a shell that chose another one compiled every outside crate twice.

The terminal view

- **The live view restarts by itself after an update**, once you pause for 10 seconds, and opens where you were. `R` does it at once. A view older than 0.6.2 still needs `R` one last time.
- Commands in the live view are coloured by word, and a click anywhere on a command copies it.
- A run's details say when `--filter`, `--case` or `--no-cache` is why it reused nothing.
- **An opened run has a table under its time line:** for each target, its busy threads and how long it waited, built and tested, with the whole run in the last row. The heading is the legend of the bars, and the mouse over a row tells the rest.
- **The row under the mouse is highlighted in every list.** On an opened run, a bar and its table row light up together, and a click selects the target.
- "Got ready" and "finished up" have a colour of their own, no longer close to "tested", and the targets in a run's details end with a legend.

## 0.6.1

Gate

- **A repo without Go no longer ends as "could not run" (FG6024, "`go env GOFLAGS` did not succeed")** when a script only names `go` and a version manager left a `go` that answers nothing. It happened to a gate that got one thread. Now only a command that is `go` itself stops there. A script runs with its `GOFLAGS` as they were, and a warning says so.
- **Lint and typecheck units keep their pass when `PATH` starts with a folder fastgate never opens**, such as the one an agent session adds under `.cswap`. Before, tools that start with `env node` ran in every gate, and with them every target with `cache-inputs = "never"`: one unchanged gate took 8.4 s instead of 1.7 s. fastgate asks such a folder only whether the program is there. When it is, the unit keeps no pass, as before.
- **A green gate now says in its text why something ran**, with one line for all targets and units that share the reason, such as `api-clippy, api-rustfmt and 5 more ran: there is no matching verified pass (environment variables changed: PATH)`. Before, only `--json` had it.
- **`fastgate why` explains lint, format and typecheck units.** Before, it said that no such target exists (FG6029), and for TypeScript it named only the checker. In `--json`, `cache` holds the last decision.
- The FG4024 warning, which offers `cache-inputs = "never"`, no longer appears for targets that already set it.

Updates

- **`fastgate update` no longer waits for a prepared service that no test uses.** A resource with `prepare` keeps its service up for later runs. The update counted it as a run (FG1030), although `fastgate queue` showed none, so it could wait for ever.
- `fastgate uninstall` still refuses while such a service is up, because it would delete the only record of it. It now says so and names `fastgate resources gc`. `--dry-run` and `--json` count these services in `kept_services`, apart from `active_runs`.
- `fastgate resources gc --help` says that it covers every project of the account, and that each release needs one free thread and does not wait for it.

Runs

- **A run or gate that starts soon after another one no longer waits 250 ms before it starts**, on a Linux machine where nothing else works. It still gets every thread. On an 8-core server, a gate of a small Rust crate after an edit of its source went from 1.28 s to 1.04 s. Work of other programs lowers the threads of a run as before.
- What fastgate does before a run starts no longer counts as work of another program, which could cost the run a thread.

Reuse

- **A pass that was found and not used now says why.** The report said "there is no matching verified pass", also when one was there and a file the build read had changed, or its recheck ran out of time. It now says "the matching pass was not used" and the reason.
- **A slow disk or a long list of files no longer costs a pass.** Before a pass is used, fastgate looks again at the files the build read. All of them shared 2 seconds, and after that everything was built again. Now each file has 10 seconds of its own, so only a file system that does not answer ends the look, and the report names the file.
- **A cold run keeps the pass of a target beside which another Cargo builds.** Before, a target could store no pass (FG6038) because Cargo wrote its own `.rustc_info.json` again in the build folder of another workspace, so the next run started it once more. On one project that made the first unchanged gate after a cold one take 177 s instead of about 2 s. A program in such a folder still counts.

## 0.6.0

Gate

- **A gate on an unchanged project ends at once.** `fastgate gate`, `lint` and `typecheck` now look at their stored passes before they ask the queue, so they no longer wait while other runs hold the machine. On an 8-core server, an unchanged gate of vite with oxlint and oxfmt went from 3.1 s to 0.4 s. In `--json`, `lease` is then null, and so are `threads` and `memory_bytes` of `lint` and `typecheck`.
- **A gate with nothing else to run now also answers for the targets with `cache-inputs = "never"`**, from their last green run in a gate, for at most 24 hours. The gate, and `fastgate merge`, name each one with the age of its result, and `--json` has them as `always_run_reused`. Any changed file, ignored ones included but not what `.fastignore` leaves out, any change in Git's own state and any red run makes them run again. So does any other start of the target in the same checkout: the old result goes before the target's first process starts, and only a green gate keeps a new one, so a run that was stopped or killed leaves none. Such a target may call `git`, `docker`, `kubectl`, `ssh` or a database session. One that may choose its tests by the last run, such as `pytest --lf`, still runs every time. A service or a list on the network is not checked again, so before a release use `fastgate gate --all --no-cache`, or `fastgate run <target>`, which starts such a target every time, as before. In a project with seven such targets and about 30,000 files, ignored ones included, an unchanged gate takes 1.7 s instead of 5.4 s. The price: a gate after an edit takes about 0.8 s longer there, 10.0 s instead of 9.2 s, because it looks at every file to keep these results. More files cost more, and a project without such a target pays nothing for this.
- **Ruff, oxlint and oxfmt units keep their pass** when they checked their full scope and found nothing. They run again when a file of the checkout changes, a docs page too. Before, they ran in every gate. The price is a second look at the files after the tools ran: a gate of vite after an edit takes 3.3 s instead of 3.1 s.
- **Ruff runs again in a project that sorts imports with it** (`"I"` in Ruff's `select`) or sets `per-file-target-version`. Before, the unit ended as "could not run" with "unrecognized Ruff progress record".
- `PWD`, `OLDPWD`, `SHLVL` and `INVOCATION_ID` never reach a lint or typecheck tool, on any system. On macOS and Windows a check from another folder or a deeper shell could miss its stored pass.

Runs

- **A gate, a commit of exactly that tree, and a second gate: the second reuses the passes of the first**, also when the commit holds `fastgate.toml`, a boundary file or `.fastignore`. Before, a run with such a file uncommitted stored no pass, so every test target ran again after the commit. While the file is uncommitted, no pass is reused, as before. A target that needs a shared step still runs again after the commit.
- **A project keeps its stored passes when a folder or a boundary has a name like a secret**, such as `docs/api-key/.fastignore`, `.fastgate/boundaries/private.toml` or a project in `apps/token-api/`. Before, one such name made every target and every lint or type check of the project run again each time, and `fastgate why` said "expected a non-secret file relative to the project".
- Services of `share: run` that do not all fit in a run's memory now start one after another, so that the run keeps enough for a build job and a test case. Before, they could leave it as little as 256 MiB, and every Rust target stopped with "the run's memory cannot fund one Rust case". A resource that no selected target uses no longer changes that split.
- A CMake project whose checkout lies in `/dev/shm` is configured again when a file changes that only its configure step reads. Before, its tests ran on the old value and could pass. The same holds for a file in `/dev/shm` that the configure step of any project reads.
- With a Git older than 2.51, an edit to the `resources` of a boundary now selects only the targets it changes. Before, it selected every target.

## 0.5.3

Lint and type checks

- **Clippy builds in the folder where the workspace's Rust tests build**, and all Clippy units of a workspace share that folder, whichever packages they pick. A crate from outside the workspace is checked once for all of them, not once for each unit. Without such a folder, or when the tests' Cargo gets other configs or variables than Clippy's, the units share one in fastgate's home.
- A `clippy.toml` that is new, or that was away during an earlier check, now always counts. Before, Clippy could answer from a build made without it and hide its findings.
- A lint beside a test build of the same checkout waits for Cargo's lock. The unit then says which folder it waited for, also as `waited_for_build_in` in `--json`. Such a lint takes longer than before, and the build less.

Busy machines

- On Linux, fastgate now asks systemd itself, over a connection it keeps. Before, it started a `systemctl` or `busctl` process for nearly every question. A small lint run with two rustfmt units started 18 of them and now starts 1. This helps most while many runs keep systemd busy.
- A run that starts right after another one gets all the threads the machine has free. Before, the CPU time of the run that had just ended could count as other programs' work, and the next run kept fewer threads for its whole life.

Runs

- Stopping a run no longer sometimes waits its whole 10 seconds. A process whose parent had just ended is now asked to stop too.
- A command that needs the room of a killed run now waits while that run's services are cleaned up. In a rare moment it ended with FG8003, "could not retire the service worker's empty slice", and ran nothing.

Databases

- A run that comes in the moment an idle `[database]` server stops itself now waits and starts the server again. It could end with FG7003, "the broker cannot verify the contents of" the server's container.

## 0.5.2

Known vulnerabilities

- Every run and every gate now checks the exact versions in the project's lockfiles against the public lists of known vulnerabilities, for Rust, npm, Bun, pnpm, yarn, Python, Go and .NET. It needs no setting. The answer ends with one line when a package has a finding, or when something could not be checked. A finding only warns.
- `fastgate vulnerabilities`, short `fastgate vulns`, gives each package, the version that fixes it, the advisory and the lockfile. `refresh` reads the lists again now, and `show` says what they know of one advisory.
- No package name leaves the machine. fastgate copies whole lists from OSV, for the languages your projects use: 3 to 39 MB for each the first time, then what changed, once a day, after a run's answer. In the global config, `refresh-days = 0` under `[vulnerabilities]` stops the downloads and `enabled = false` the whole check.
- A project turns findings into a red gate with `fail-on = "high"`, or another severity, under `[vulnerabilities]` in `fastgate.toml`. Such a gate also exits 3 while something is unknown. `exclude` leaves lockfiles out, and `[[vulnerabilities.accept]]` accepts one advisory, with a reason, until a date.
- CI never downloads a list by itself. A project with `fail-on` needs a step with `fastgate vulnerabilities refresh` before its gate there.
- The live view has a page for it, Vulnerabilities: every project with its worst finding, and `u` reads the lists again.
- Not checked: Go's standard library, packages from Git or a private registry, and npm's history of malicious packages, which `npm-malware = true` in the global config adds.

Rust builds

- A Rust build now uses all of its run's threads. Before, it kept the threads it started with, so a long build could run on two of eight cores while the others stood idle. The Rust targets of one run build one at a time, the one that started first going first.
- Builds run at a low priority, so the tests beside them keep their speed.
- A build and the Rust and pytest cases beside it share the run's memory, in `fastgate run` as in a gate, and what does not fit waits. A build leaves room for one case. Before, a run could start more compiler jobs and cases than its memory holds.
- The time a target waits for another target's build no longer counts toward its `timeout`, nor toward the time its cases have to start their resources.
- A Rust target whose build is done starts its tests on the first of its threads that is free. Before, one long test of another target on one of them held up the whole target.

Resources

- **A resource says how much memory it may use**: `memory: 768MiB` in its file. fastgate reserves that for each copy or warm service, in place of the machine's `container-memory`, so small servers leave more room for tests and more pytest workers fit. Every command of the resource gets the size, as `{memory}` and `FASTGATE_MEMORY`. Such a project needs `min-version = "0.5.2"`. A file without the key works as before.
- `postgres.sh` holds its server to that size. Without the key, a server could use 3 GiB while the queue held 1 GiB for it. Copy the new `postgres.sh` into your project to use the key.
- A service killed for memory now fails the target it served, with a message that names the resource and its `memory` key, and no pass is stored. Before, the tests failed with a lost connection, or passed. A script that starts a container says so with the words "killed for memory"; `postgres.sh` does.
- A target with resources gets its measured share of the run's threads, as one with `[database]` does.
- `fastgate config migrate --databases` writes `memory` for a database whose limit this machine sets under `[db]`.

Gate

- A gate with nothing changed looks at its inputs once and answers. Before, each rung looked again. On an eight-core server, an unchanged gate with 37 Clippy units went from 27 s to about 1 s, together with the stored Clippy and rustfmt passes below.

Queue

- A run whose waiting time ends while it reads the queue's files now says that its time ran out, with FG8011 and the reason it waited. Before, it could say that a queue file could not be read, FG8002. The exit is still 3.

Runs

- The command that a stopped run prints for the work left over is right for several `--filter` flags. Before, all of them stood inside one pair of quotes and matched nothing. A text that starts with `-` is printed as `--filter=-x`, which reads back too.
- A run stopped with Ctrl-C while its test database opens no longer leaves a session and a half-built template on the test server. A stopped run also no longer waits up to 10 seconds for a process that has already ended.
- A run without `XDG_RUNTIME_DIR`, such as one from cron, now gets its memory limit on Linux when the account's systemd user manager runs. Before, it ran without the limit, or failed inside a lease.
- Every login of an account now asks the same systemd user manager. Before, a login whose environment named another one could count a live run as gone and give its threads away.

Lint and type checks

- **An unchanged Clippy unit answers from its last pass and starts no Cargo**, on the lint and the typecheck rung and in every worktree. The pass ends with an edit to anything the build read: a file of its packages or of a local package below them, a file that `include_str!` or a build script takes from elsewhere, `clippy.toml`, a feature, a variable that a build script names, or the toolchain. A new file anywhere in the checkout ends it too.
- **An unchanged rustfmt unit answers from its last pass** in a gate that checks its full scope. The pass ends with an edit to one of its `.rs` files, a rustfmt config, an edition or the toolchain.
- `fastgate lint` takes `--no-cache`, as `fastgate typecheck` does.
- A `fastgate run` that builds Rust no longer stops a lint or type check of the same checkout with FG9013. The check now passes by Cargo's build folder, when Git ignores all of it and tracks nothing in it. A file in there that a tool names as its input still counts. A check that reads one without naming it does not notice a change to it; `!/target/` in `.fastignore` has the folder watched as before.

Busy machines

- When memory runs low, fastgate stops one run to free some. One unreadable file in the queue's folder, or a full disk, could make every running command stop itself instead, with exit 3. Now an unreadable record is passed over, and a run that must stop does so even when that cannot be written down.
- One slow read of a small file no longer costs a run its result with FG8011, "read deadline elapsed". A read may now take up to 10 seconds when its run has the time, and the launcher's note of how the command ended is asked for again.
- FG6024 says "run mise install" only when a program is not there. Any other cause, such as systemd that did not answer in time, points at the log.
- A mypy check no longer stops with FG9013, "mypy's verified config changed before launch or could not be rechecked", when its config files are read slowly. Such a read may now take the check's own time, and a late answer is asked again. A config that really changed still stops the check.

## 0.5.1

Files compiled into a program

- An edit to a file that a build compiled in, such as a page a Rust crate takes with `include_str!`, now selects the target that compiled it, also when no boundary owns the file or `docs = "exclude"` leaves it out. Before, `--changed` and `--delta` ran no test for such an edit. In `plan --json` the reason's kind is `compiled-in`.
- fastgate learns these names from the compiler's own report, for Rust and CMake, so nothing is scanned. The list starts with a target's first fresh build under 0.5.1, and all worktrees of a project share it.
- A machine that never built the target, such as a CI runner, has no such list. The new warning FG2063 names each such file, once in a run and in every `fastgate check`. Add the file to the target's `reads` to select it everywhere.

Cargo

- `fastgate check` names a Rust target that builds into a folder outside the checkout, through `target-dir`, `CARGO_TARGET_DIR` or Cargo's own config. Several checkouts that build into one folder compile each other's crates again and replace each other's programs. It is a hint, and nothing is refused.

Queue

- A short pause of the machine while fastgate read the CPU could make a running run look busier than it was, so work outside fastgate went unseen and the next run got too many threads.
- Cancel marks from before a restart, and folders that a launch left when it died early, no longer stay in the queue's folder.

Resources

- `copies` in a resource file also takes a range, such as `copies: { min: 2, max: 9 }`. A whole pytest suite then starts as many private servers and workers as its share of the machine has room for, so one config runs on 8 cores and on 32. Both numbers count pytest's own controller. A plain number stays exact.
- `fastgate config migrate --databases` proposes such a range for a pytest suite.
- A test server that Docker is already removing no longer fails its target with FG7002. fastgate waits for Docker to finish, for at most 30 seconds.

Large projects

- A target that reads very many folders no longer stops with FG8011, "Argument list too long". A worker now gets its plan in a private file instead of on its command line.
- `fastgate merge` no longer stops with FG3004 when a merge changes thousands of files.
- `fastgate plan` prints the whole command that lists every target, where it shows only some of them.

Lint and type checks

- **A Clippy unit no longer passes when another unit's build hid its finding**, which could happen in 0.5.0 and older when two Clippy units have the same `root` and pick different packages, such as `--package=a` beside `--package=b` or beside the whole workspace, so if your project has such units, run `fastgate gate --all` once after the update.
- After the update, the first Clippy check of each project compiles everything once more, because the units build in folders with new names. The old folders stay in `cache/<project>/lint/` in fastgate's home, `~/.fastgate`. To free their space, delete that `lint` folder when no run is active.
- On Linux, a package install in another checkout no longer stops a check here with FG9013. Package managers such as Bun link one stored file into every checkout, which moves the file's change time but not its content. An edit, a replaced file and a changed folder still stop the check, and so does an install that also changes a folder a link leads through. An edit in place that also puts the file's old write time back can go unseen on a linked file.
- FG9013 names the file that changed.
- The help says that `gate --no-cache` saves no pass, which is how it is meant to work.

Databases

- A pytest suite whose workers create and drop their own databases, on `[database.<name>]` or on the shipped PostgreSQL recipe, no longer ends with exit 3 after every test passed. It happened now and then, when PostgreSQL's own cleanup was working in a database that a worker dropped with `DROP DATABASE ... WITH (FORCE)`. If you copied `postgres.sh` into your project, copy it again.
- When a run has too little memory or too few threads for the servers of a pytest suite's workers, it now stops with a code of its own, FG7023, which says so. Before, it said that the broker's state could not be read. The exit is still 3.

Install

- `install.sh` now checks that the program it installed is the version of the newest release. Before, it could not read that version from GitHub, said "(newest)" and skipped the check. It also takes the program and its checksums from one release, even while a new one is being published.

Security

- fastgate is built with `serde_json` 1.0.157, which fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.

## 0.5.0

A test can now have a database, a container, a Compose stack or a server of its own. You describe it once, as plain commands in a file. fastgate starts it only for a test that must run, and removes it afterwards.

**Before you update.** Nothing stops a run that passed on 0.4.5, unless your project already has a `.fastgate/resources/` folder:

- fastgate now reads `.fastgate/resources/`. Each file there must be a resource file ending in `.yaml`, except under `scripts/`. Move any other file out.
- `[database.<name>]` still works, and nothing in it has to move.
- Set `[general] min-version = "0.5.0"` once your project has a resource file, so an older fastgate names the version it lacks. Without one, your `min-version` can stay.
- An older fastgate on the same machine counts a shared service's memory once for each run that uses it, so it may wait longer than it needs to.

Resource files

- A file such as `.fastgate/resources/mail.yaml` holds the commands that start, check and stop one thing a test needs. A boundary or a target names it: `resources = ["mail"]`. The commands can be anything: Docker, Compose, a local server program or a file copy. fastgate knows no engine and needs no plugin.
- An unchanged test reuses its pass and starts nothing. The pass counts the resource file, every file under `inputs`, the tools, and what the `identity` command prints, such as an image's ID. When one of them changes, every test that uses the resource runs again.
- Each copy gets an ID, a private folder and a port of its own, so runs in several worktrees do not meet. What the commands write to `$FASTGATE_ENV`, such as a URL, reaches the test.
- Commands do not inherit variables such as `DATABASE_URL` or `DOCKER_HOST` from your shell, so a test does not reach a development service through them.
- `stop` runs after the test and all its processes have ended, also after a failure or a cancelled run. When a run is killed, a later run stops what it left behind. `fastgate resources status` lists what is still held, and `fastgate resources gc` cleans it up.

Private, shared and kept copies

- Each test gets a private copy. `share: run` gives all tests of one run the same copy, for a service nobody changes.
- `copies: 3` starts three private copies before one test command, for a runner that starts its own workers.
- `prepare` makes files once, such as a seeded SQLite database, and later runs reuse them, also in other worktrees.
- With `release`, `prepare` can start a server that stays up between runs, and each test gets a cheap private part of it. fastgate checks the server before each reuse, and replaces it once if the check fails. A later run ends a server that sat unused for 30 minutes, and the queue ends it sooner when it needs the memory.
- `max-copies` limits how many copies of a kept server live at once, over all runs on the machine.

Pytest suites

- A `pytest` target with `split = false` can use resources, also with a fixed number of local pytest-xdist workers. Give it one copy for each worker and one for the controller. fastgate checks the count before anything starts, and a worker that dies fails the suite.

A clean copy for each test case

- A native Rust target gives each test case a copy of its own, and a `per-file` command gives one to each file. A retry gets a new copy, and a case that does not run gets none. `threads` limits how many copies live at once.
- The commands can read `$FASTGATE_CASE`, the name of the Rust test or the file, for example to load the right fixtures.
- Building, listing and doctests get no resource.

PostgreSQL and other recipes

- The agent skill has recipes to copy: one container, a Compose file for tests, a project's own Compose file changed for tests, and PostgreSQL.
- The PostgreSQL recipe keeps one server, runs your migrations once, and gives each test a private migrated copy. On an 8-core server (EC2 m7a.2xlarge), making and dropping a copy took 82 ms with `psql` installed and 164 ms without.
- `fastgate config migrate --databases` shows how each `[database.<name>]` would look as a resource file. It writes nothing.

Helper scripts and warnings

- Helper scripts go in `.fastgate/resources/scripts/`. Every resource counts every file there, so an edit to a helper never leaves an old pass.
- `fastgate check` warns when a command names a file that `inputs` lacks or runs a project script from another folder (FG2062), and when no test uses a resource (FG2061).

When a resource fails

- The error names the file and line of the command and shows the last 15 lines it printed, on screen, in `--json` and in the target's log. Secrets fastgate knows of are hidden. When a later run repeats a `stop` and cannot know the secrets, it leaves the output out and says so.

Fixed

- On macOS and Windows, a run of two or more targets could stop with FG8011, "the execution recipe changed while the job waited". Such runs now finish, and every release is tried with two targets on each system.
- A filtered pytest run whose Python died before the tests were collected now shows that failure, instead of saying that the filter matched no test.
- The first run in a new worktree makes the missing build folders before it reads the inputs, so its passes are stored and the next run reuses them.
- When a link leads to fastgate's home folder, a run no longer warns with FG5005 that it could not keep its explanation.

Known limits

- Resources work for `command` targets, native `rust` cases and `pytest` targets with `split = false`. Another target that names one stops with FG6024, and so does a Rust target with only doctests. Keep `[database.<name>]` or a step for those.
- On macOS, resources work with files and with a server that fastgate runs beside the test (`background: true`), with `stop: []`. A `stop` command and a server kept between runs need Linux with systemd. Windows and Linux without systemd refuse every resource.
- On macOS a copy has no memory limit of its own, and a run killed with `kill -9` leaves its private folders behind.
- When a run is killed and you then edit the resource's files, the later clean-up of a resource without a kept server refuses the edited files. Restore the original files, then run `fastgate resources gc`. A resource with a kept server cleans up from its saved files.
- fastgate cannot see which files a command opens. A file missing from `inputs` can change while an old pass still stands.
- fastgate reserves memory for each copy (`container-memory`, 1 GiB unless you change it) but cannot limit what Docker runs. Give the container a limit of its own.
- `copies` is a fixed number and each copy needs one thread, so a pool of 9 cannot start on a machine with 8 cores. `[database.<name>]` starts fewer workers there. Keep a big pool on it for now.
- Copies start one after another, so several database servers for one pytest suite start more slowly than with `[database.<name>]`.
- When fastgate is killed while it makes a `[database.<name>]` copy, that copy can stay on the test server. `fastgate db gc` then refuses it with FG7013 until the server stops. This was so in 0.4.x too.

## 0.4.5

**Before you update.** These changes can change what a run shows or how you work, though none stops a run that passed on 0.4.4:

- The live view hides narrowed runs, those given `--filter` or `--case`, at first: their rows and their part of every page's sums. The chip after the project chip says how many it hides, and `n` or a click on it shows them. A failure a narrowed run met stays on Errors either way, and a usual time counts full runs only either way.
- The run store takes two new steps, 16 and 17: summaries kept with each command, which the first command after the update fills from the kept runs once, and a table of suggestions with their status. A 0.4.4 build on the same machine still writes to it, and a 0.4.5 view counts its commands. The new columns and indexes add about 8% to the file: at 20,000 runs a day for the 92 kept days, about 1.84 million commands, it measured 744 MB.
- `--filter` repeats: `--filter a --filter b` runs the cases whose name holds either text, in one run. Batch the texts you check into one run instead of one run per text. Repeat the flag, never a comma list, because a comma can be part of a test's name. A text no target of the run takes stops it with FG6030 and exit 2, after the other texts' cases ran.
- The skill's `starter` and `apps-stack` templates run the project's own check command, `scripts/check.sh` in the example, and name no `ctl`. Point `command` in a copied `repo.toml` at the command your repository uses.
- `[retention] listed-runs` now sets how many of the newest runs each live view document carries for the other pages, such as Now and Disk. The Runs page lists every kept run.

Analytics at scale

- Analytics read summaries kept as each command lands, so a read costs the buckets it shows, not the kept runs. At 1.84 million commands the Analytics page reads in about 334 ms and the commands with their causes in about 253 ms, where the causes read alone had taken more than 14 minutes.
- The Runs page lists every kept run of the range and project it shows, read from the store in windows of about 200 runs around the rows on screen. Sorts and finds go over every run, and a key press never waits for the store. "What ran" is no longer a sort.
- Usual and slow times on Speed, Runs and Improve, and the gaps on Analytics, read from log-scale buckets, 32 per doubling, so a median reads back within about 1% and the view writes `~` or "about" beside it. The gap between a session's runs is now about its median.
- A narrowed run no longer moves the full runs' gap, streak to green or repeat on Analytics.
- A view of 0.4.5 opened on a store 0.4.4 wrote reads Analytics and the causes from the kept rows until 0.4.5's first command, instead of showing nothing.

Suggestions you can follow

- FG6918 advises splitting a test target whose median run takes a minute or more and whose case time spreads over several groups, naming the largest groups and the time each holds. The same target's FG6912 and its gate's FG6913 fold into it.
- `fastgate improve` lists each suggestion the project's gates stored, followed over time: its id, status, how many refreshes saw it and what to change. `fastgate improve set <id> <status>` saves `not-started`, `in-progress`, `fixed` or `dropped` in the store, so a crash or an older fastgate never loses it. fastgate calls a suggestion fixed by itself after 10 gate refreshes in a row miss it, never over a person's `fixed` or `dropped`; one a person fixed that a gate still finds reads `not-addressed`. `fastgate status --machine --json` carries them under `insights.projects[].tracked`.
- The live view's Improve page lists the project, the test target, what to change, how often it was seen, how sure that is and its status, and on a wide screen what it saves a day. `x` moves a stored suggestion's status, and Details draw the target's last 30 days.

Code and skill

- fastgate's code, schemas and skill name no `ctl`, project-setup template or its scripts, even as examples. The `wrap` key's example is a `systemd-run` memory scope.

## 0.4.4

**Before you update.** These changes can stop, fail or rerun a run that passed on 0.4.3:

- A target's `container-images` are always asked of the engines its own commands name, or Docker when they name none, in the target's own environment, because its tests can start containers themselves. A step's command only adds the engine it names. So a target whose only Podman or nerdctl use is in a step needs Docker to answer for its images; otherwise it runs every time and stores no pass.
- A `**` read no longer counts the files in a cache folder such as `__pycache__`; only a glob that spells the folder out does, as `app/__pycache__/**`. Python loads that bytecode only beside its source, which the read still counts.
- A database schema PostgreSQL already has or reserves, `public`, `information_schema` or a `pg_` name, stops the config load with FG2013 instead of failing the template build later.
- A shared test database server stops itself once no run has held it for `idle-stop-minutes` (30 by default), so the first run after a quiet spell starts a new one. It needs `sh` and `psql` in its image to do so, as the official `postgres` images have; without them fastgate warns once and `fastgate db gc --stop` stops it. The server records move to format 4, so 0.4.3 and 0.4.4 on one machine never share a server, and each database template builds once again.
- Tests and steps no longer see the caller's git variables, such as `GIT_DIR` from a git hook. A target's own `env` can still set one.
- A target whose program is found only in a `PATH` folder fastgate leaves out by name, such as a Python environment called `.env` in the checkout, stops with FG6024. Rename the folder to `.venv`.
- A unit launched by `bun run` or `bun` starts the tool's own file, so a package script named after the tool, such as `tsc`, no longer runs in its place.

Known limit

- When a step starts its containers through a helper that names no engine, such as a `start-db` script, and the step's environment reaches another Docker daemon than the target's, fastgate asks for the images only on the target's daemon, so a change to the image on the step's daemon alone keeps the pass. Give the step and the target the same `DOCKER_HOST`, or name the engine in the step's own command.

Failures you can read

- The live view reads a failure the same way on every page: its kind, a short gist with long values folded, and the two sides of a comparison. A failed run's row on the Runs page keeps its time bar and marks at its end how much failed and where. The Causes page keeps room for each cause's gist first, and where space is short its Where keeps the file, the line and the target before the folders.
- An agent's failure block names the failure's kind and gist on its first line. When that line folds a long value, the whole first cause line follows it, so the two sides of a comparison stay readable, in seven lines at most.
- The mouse over a target's row of a run's time line marks the row and tells its facts, as Tab does, without reading its log or changing the chosen target.
- One click on a project or days chip, or on the switch under the machine, works on every filtered page, also when that click opened the page. In the project list a click picks a row, a click outside closes it as Esc does, and its foot names both.
- Every page shows the selected row in one Details panel. A command stands as a block with a `[copy]` button, and `c` copies it. A time shows its comparison in colour and sign. Where the list would lose its core columns, Details stands under it instead of beside it.
- The Errors page names each cause by its kind (assertion, panic, exit N, timed out, not run) and the test it was met in, and leaves the whole message to Details. `o` in Details opens the cause's newest run on the Runs page, and Esc comes back.
- A failed template build shows its notes, the build's last lines and its log's path, wherever the run shows the error: the end summary, `--agent`, `run.log` and `fastgate last`.
- A case supervisor that fails names its reason (FG6027) on macOS too, cut to 400 bytes, instead of only its exit status.
- When a target makes a new Git-ignored folder while other targets wait on the same steps, FG6025 names the folder, the targets that may have made it, and the `.fastignore` line that settles it: `/<folder>` if no test reads it, `!/<folder>` to keep it counted.
- When only a folder a target reads moved, as when a borrowed build made a `target` folder beside a read, FG6034 says a name was made or removed there and names the folder, `.` for the top of the checkout, instead of saying the files changed.
- The live view shows each project by one name on every page. A name no other project has stands alone; two or more of one name each add the fewest folders of their main checkout that tell them apart. A run's Details ends with the whole ID, and the picker matches typed words against it.

Speed

- A `!` line in a `.fastignore` widens selection only for the targets that can reach a Git-ignored file it keeps. Before, one such line, as `fastgate config migrate` writes, selected every target on every change: a one-line edit in a large workspace ran 28 targets instead of 2. `fastgate plan` names the file and line that widened it.
- An ignored file that another worktree's install links to the same stored file, as bun, pnpm and uv do, moves only its change time. `fastgate plan` then reads that file and leaves the target out when its content is the recorded one, and `fastgate run --changed` and `fastgate gate` keep the new stamp, so later plans read it no more.
- A target whose `container-images` or `[database]` image is missing from the machine runs and stores nothing, and the other targets that need the same steps go on. In 0.4.3 they all stopped with FG6025.
- A `.pyc` file a Python program writes under a target's `**` read while other targets wait on the same steps no longer stops them with FG6025.
- A formatter unit that checks file by file, such as oxfmt, asks the tool about the files it skipped last time, such as images, fonts and lock files, in one call of their own. On a 3,669-file web tree whose formatter skips 123 files, a run starts the tool 4 times instead of 437. The tool's own counts still decide every file, so a stale list costs starts, never a pass.

Database tests

- A migration may create what the project's image allows a superuser, such as `CREATE EXTENSION vector`: the template build starts from `template1` and signs in as a superuser of the test server's own. Each copy's role still owns its copy and is no superuser. The template key changes, so each template builds once again.
- A schema PostgreSQL already has or reserves, `public`, `information_schema` or a `pg_` name, is refused when the config loads (FG2013), because no template with it could build.
- The URLs pytest-xdist workers get through `worker-urls-env` carry their copy's search path, as `{url}` does, so a plain query finds the copy's tables.
- `{container}` names the test server's Docker container, so a build, a test's `env` or a hook can join its network with `--network container:{container}`.
- A shared test server stops itself once no run has held it for `idle-stop-minutes`, even when the fastgate home that started it was deleted, as a CI job or a test does with a temporary home. Each run holds it from its join to its end, and so does the command `fastgate db run` starts; a process that died lets go with it. Up to 0.4.3 such a server ran until a later `fastgate db gc` in the same home, so a deleted home left it running for good.

Commands

- `fastgate merge` shows what a successful `[merge] after` command printed, in its text and as `merge.after_output` in `--json`.
- `fastgate update` and the live view's Install write only over a file that answers as a fastgate, on every system, and compare the release with the version that file names. After another update replaced the program, the live view says `fastgate <version> is installed; press R to restart.`, and `R` starts the new program in its place, in the same pane.

Fixes

- Tests and steps never see the caller's git variables, such as `GIT_DIR` from a git hook, `git bisect run` or `git rebase --exec`, so a test's `git init` can no longer turn the caller's repository into a bare one. A target's own `env` can still set one.
- A `PATH` folder fastgate leaves out by name, such as a Python environment called `.env` inside the checkout, is named once with FG6024 and the fix, rename it to `.venv`. A target whose program is only in such a folder stops with FG6024, and a kept `python3` ahead of it is still found.
- A unit launched by `bun run` or `bun` starts the tool's own file, so a package script named after the tool, such as `tsc`, never runs in its place.
- On macOS, a path under a system link that only root can change, such as `/var` or `/tmp`, is followed and verified instead of refused, and so are `/bin` and `/lib` on Linux. A link its user can change is still refused.
- On macOS, a process group whose leader ended before fastgate first looked at it is named, so its start no longer fails.
- A step whose target sets a variable the step inherits, such as `PATH`, `PGSERVICE` or `HOME`, counts the inherited value in the target's key, so a change to it runs the target again. A step that starts in another environment or folder than its target is read in its own: its programs, modules, home settings and the container images of the engine it reaches. Before, the key read them through the target's, so an edit the step saw could reuse the old pass.
- fastgate starts itself again from its own file after a build or an install replaced the program, instead of failing every launcher, worker and case supervisor with FG6027 `No such file or directory` on Linux.
- A case supervisor reaps a helper its test left that has exited within 100 ms, without waiting for a signal, so a test that polls the helper sees it gone.

The agent skill

- The skill holds a testing guide: static checks, tests and suites, test speed, review passes and state machines. It adds templates for a starter project, a Bun web app and an apps stack, with a schema of its own. The starter shows `[merge]` hooks for a repository that raises its version at merge.
- The install page names 0.4.3's known limits and what the test database build cannot do yet. The skill names every command and flag an agent types, including `fastgate config schema --fragment`, `fastgate run --max-output` and `--write-cap`, `fastgate tui theme` and `--project` on `cache` and `queue cancel`.
- The skill names the git variables tests never see, the `PATH` folders fastgate leaves out, which `.fastignore` lines widen selection, FG6025's hint, and the test database's superuser build, `{container}` and reserved schemas.
- The skill says what a step inherits counts in its target's key, when a shared database server stops itself, that cache folders and hard-linked ignored files no longer rerun a target, and the known limit of a step's helper on another Docker daemon.

Inside fastgate

- Go test fixtures get the compiled standard library again, from one seed per toolchain that is pruned safely. Without it, every Go fixture compiled the standard library cold, and a slow CI runner stopped a case over its budget with FG6023.

## 0.4.3

**Before you update.** Three changes can stop or fail a run that passed on 0.4.2:

- A project whose `[general] min-version` is below `"0.4.2"` stops with FG2060 and exit 2. Run `fastgate config migrate`, which converts anything old and raises `min-version`, then `fastgate check`, and commit. A project without `min-version` is read key by key, as before.
- Each case of a database target may hold 16 connections on every machine, set by `connections-per-case` on `[database.<name>]`. Before, the limit was the test server's pool divided by the run's threads, at least 16, so a case that needed more passed on a narrow machine and failed on a wide one. A case that needs more now fails everywhere, with FG7022 naming the key, until you raise it.
- The test database server is replaced once on its first use, because its log lines now carry what FG7022 reads.

Which tests run

- A target is looked up for ignored files on every change set only where its config spells a path into them: a `reads` glob or a boundary `include` whose part before the first wildcard lies at or below a folder Git ignores, such as `dist/**` for an ignored `dist/`. In 0.4.2, a wildcard that only reached an ignored dependency install, environment, cache or build output, such as `web/**` over `web/node_modules/`, planned its target on every edit. Such a wildcard now plans nothing for it, and the target's key still catches a new file there on its next run. A boundary `include` that spells a path into an ignored folder now plans its target as a read does. To make a gate watch an ignored folder, spell its path.
- A `reads` entry that matches a folder, such as `shared` or `shared/*` over `shared/api`, selects its target when any file below the folder changes or is deleted, as the target's key counts them. Before, the entry had to match the changed path itself, so an edit below the folder could leave the reader out.

How the gate covers a change

- A passing lint Clippy unit credits the modules it checked on the gate's typecheck rung when it is the same build as the typecheck unit. A shared pass whose files a rung's command edits is confirmed again before it counts, with FG9013 if it no longer holds.
- Clippy credit knows each target's `cfg`: fastgate asks rustc for every target a Clippy unit builds, so a module gated by `target_os` earns credit for the target it was built for. A build that can set `cfg` itself, through `--cfg` in its flags or an `@file` argument, proves nothing about a `cfg` it does not show.
- `[gate.without-paths]` names lint or typecheck paths the gate may leave unchecked: a changed file that no unit checks then needs no pass on that rung. It never hides a finding, a failure or a selected target, and every gate report that uses it shows the files as intentionally unchecked, in text and JSON. Each glob starts with a literal folder: no leading wildcard, no `[...]` class, no backslash, no absolute path and no `..`. Only a committed project file may set it, and `fastgate check` warns with FG9020 for a glob that matches no tracked file.
- Each lint and typecheck unit has its own 8 MiB report allowance, so one noisy unit no longer stops the others with FG9004. A run keeps at most 100,000 findings in 8 MiB across its units; a unit past that shows as not run with FG9019, while clean units still pass.

Database tests

- A case waits for room on the test server instead of getting fewer connections, so its result no longer depends on the processor count.
- A case the server refuses for too many connections cannot run, with FG7022, even when the test's client only saw a timeout. The cause quotes the server's own log line for that case's database copy.
- Two commands that share the test server, such as two worktrees, wait for each other, shown as `database broker wait` in the run's status and `broker_wait_ms` in the JSON, instead of stopping with FG7004. Every such wait ends at the waiting target's deadline with FG7017, which names what it waited for.
- An error the server sends before it is ready is reported instead of lost.

Speed

- A run that reuses many targets looks at ignored files once, shared between targets with the same inputs, under one 128 MiB budget, judges each entry a scoped walk leaves out once, and reads each `.fastignore` once. On a large workspace, fastgate's own time in an unchanged run fell from 38 s to 12 s.
- A shared preparation hands its result to its consumers by folder names, so an ignored file another target writes beside a tracked one, such as a log, no longer stops the consumers with FG6025. The check across the preparation's own steps stays strict: a new entry in a folder that holds a listed file runs the steps again, unless the folder's ignore rules cover every new name.

Messages and config

- FG9004 for a Cargo workspace a Clippy or rustfmt unit cannot read names the manifest, or the source file for rustfmt, and ends with Cargo's last error line, without colour codes and with secrets masked.
- `fastgate check` shows the version a config was written for, the running fastgate and the oldest config it reads, in text and as `versions` in JSON.
- `fastgate config migrate` removes the comments of the keys it moves and a `[cache]` table it empties, and keeps every other comment in place. A tracked config file deleted from disk counts as gone, so `fastgate check` no longer stops with FG2054 before the deletion is staged.
- A lone `fastgate typecheck` or `fastgate lint` whose worker failed reports the worker's own cause, not a general drift.
- An FG6025 stop that names no changed path says why instead of "path details unavailable", as `unnamed` in JSON: the proof has more rows than one index holds, with its largest folders and their shares, or the run had spent what its indexes may take, or the index could not be written or read, or only the key beside the files changed. FG6034 names up to three changed files whose names may be shown, or says that none was identified or that their names are protected.

Fixes

- A target whose `cwd` a step it needs creates no longer stops every consumer of that step with FG6025 on a fresh checkout, which was broken since 0.4.2: until the step makes the folder, fastgate asks every question about that target's tools, such as a runner's version, from the nearest folder above that exists, and a look before the steps that cannot finish, such as one for a tool the step installs, makes the steps run once more instead of proving nothing. FG6025 "incomplete evidence" now names each consumer that had no evidence, on which side of the steps, and why. A target whose `cwd` is missing when it starts fails with FG6024, which names the target and the folder, and a target that needs no step reuses no pass while its `cwd` is gone.

- A folder a tool makes beside a target's reads, such as Cargo's `target` folder beside a manifest the target reads or beside a folder a boundary's `include` reaches, no longer stops the consumers of shared preparation steps with FG6025 when no file the target reads changed. A consumer compares the files and the empty folders its reads count, not the times of the folders that hold them. Across the steps and while a command runs, the folders' times still count, so a file made and removed there still runs the steps again. FG6034 stays strict across a borrowed build, because the build may have read such a file: a folder a neighbour changes beside the reads can still keep that target's pass from being stored, and never gives a wrong pass.
- A program that imports an installed package, such as Python writing `__pycache__` into a package in a virtual environment, no longer stops the consumers of shared preparation steps with FG6025. At the handoff an installed package folder counts by its entries without a `__pycache__` folder, so a file added to, removed from or rewritten in its top level still stops them. Across the steps its own stamp still counts, so a cache the steps write costs at most one more run of the steps. Not caught, as before this release: a rewrite of the same size that keeps its time, a change inside a subpackage, and a change behind a link in the package.

Known limits

- An image that `container-images` or a `[database]` names and that is missing from the machine stops every consumer of the same preparation steps with FG6025. Pull the images first (`docker pull`). Fixed in 0.4.4.
- A new `.pyc` file in a `__pycache__` folder under a target's declared `**` read stops the later consumers of the same preparation steps with FG6025, and names the file. It happens when a Python program imports code from that folder while the consumers wait. Set `PYTHONDONTWRITEBYTECODE=1` for the program that writes it. Installed packages are not affected. Fixed in 0.4.4.

## 0.4.2

**Old ignore settings must migrate.** If your project uses `.fastgate/.fastignore`, `[cache] exclude` or `include-ignored`, update fastgate on every developer machine and CI runner first. Then run `fastgate config migrate --dry-run`, review the diff, run `fastgate config migrate` and `fastgate check`, and commit the changes together. Until you convert those settings, 0.4.2 stops with FG2057 and exit 2.

One set of ignore rules

- Put a `.fastignore` at the project root or in a subfolder. Git’s ignore rules apply relative to each file. For example, `/logs/` at the root skips the top-level logs folder, while `logs` matches at every depth. A `!` rule can restore a path only if its parents are open.
- The same rules apply when fastgate selects tests, decides whether a pass still holds, watches files, audits reads and scans for lint and type checks. A boundary’s own `ignore` still applies to that boundary alone. Use a target’s `reads` for an input it needs even under an ignored folder.
- The old cache keys are gone. Migration moves the old rule file to the root, turns project exclusions into rules and project inclusions into `!` rules, and carries target and boundary inclusions into the affected targets’ `reads`. It sets `[general] min-version` to `"0.4.2"` unless the project already requires a newer version. Run `fastgate config migrate --check` to confirm nothing remains to convert.
- Commit each rule file. FG2059 warns when Git hides a known config file. A Git-ignored, untracked rule file cannot narrow a check. A committed rule file still applies even if a Git pattern matches its name.

Which tests run and when a pass holds

- The 50,000-entry budget for ignored inputs counts retained entries once, including loose files beside tracked source. Discarded logs and repeated listings of the same Cargo output no longer spend that budget. The run report and `fastgate why` name the folder where the limit was reached. Windows keeps the previous listing limit when the walk retains programs or file links.
- A temporary input can appear, be read and disappear before a test ends. Fastgate checks folder revisions during the run for declared files, missing paths, directories, globs and links. It stores no pass if a relevant folder changes. A missing file whose parent stays unchanged can still earn a reusable pass.
- A folder or glob in a step’s `inputs` selects its consumers when a matching file changes, appears or disappears. An unrelated edit no longer selects them all just because the input names a folder or a pattern. When Git cannot verify the inputs, fastgate still selects the consumers.
- A run where many targets reuse their passes now checks them in one final decision, not once per worker, and shares each look at the files between targets with the same inputs. Each target still gets a fresh confirmation after any fresh work. The run report times Git, the ignored-folder walk and file stamps separately.

Shared preparation

- If a successful shared recipe changes a watched file or folder, fastgate runs the recipe once more with clean staging. If the second attempt leaves the inputs alone, the tests run and can store passes. A failed step gets no retry. A reused result waits for the final input check.
- If the inputs move again, cannot be verified or change before a consumer starts, FG6025 explains why the test could not run. The report, its JSON and `fastgate why` show the changed paths when available. Replacing a file with identical bytes still counts. Leave correct outputs alone and put temporary files in `FASTGATE_RUN_DIR`.
- A tracked file inside an excluded folder no longer makes temporary files beside it block the tests. FG6025 distinguishes changes during preparation from later changes before a test starts. It can name other targets active then and no longer lists unchanged packages as changed.
- FG6025 identifies a changed `.d` file under a Cargo build folder as probable dependency information. It suggests a `.fastignore` rule only when fastgate knows of no reader or keep rule for the folder. Check that no test or build tool needs anything there before excluding it.
- When a step exceeds its time limit, the blocked targets now report the limit and the step’s log. Previously a worker could report an internal error with no cause.
- With a write cap, a run no longer ends “could not run” when a worker with several threads exits while its write counter is read. Fastgate waits for the exit to finish, for at most 100 ms, and charges the writes when the process is reaped. A worker that is still running and cannot be measured still stops the run.

TypeScript and the gate

- A `tsc` unit now uses `bun check` by default when a compatible Bun 1.5 or newer is available. Fastgate checks the project pin first. To keep the project’s TypeScript compiler, set `checker = "tsc"` under `[typescript.typecheck]`. To require Bun without fallback, set `runner = "bun-check"` on the unit.
- FG9018 explains a fallback to tsc or warns when Bun’s checks may differ from the project’s TypeScript settings. A transform plugin requires a verified patched tsc. The typecheck report’s `checkers` field and `fastgate why <unit>` name the checker and where it came from.
- A gate runs Bun without saved compiler state and reuses only a gate pass. A failed check clears both the gate and standalone passes and the saved state.
- `fastgate check` warns with FG9017 when a native unit checks a language in a folder on only one of the lint and typecheck rungs. The warning names the missing coverage before an edit fails the gate.
- The agent skill now covers every command and config key, with worked examples and templates that check each language on both gate rungs.

Inside fastgate

- This repository now uses `fastgate gate` to check changes and `fastgate merge` to land them. Its old `ctl gate`, `ctl test` and `ctl merge` commands are gone. Release checks run the underlying tools directly. Other projects need no change to their own gate scripts.
- After the merges and before release, a full `fastgate run cli-tests` on `main` caught 49 CLI regressions. The fixes cover optional inputs, native checks through links, shared builds, ignore migration and the diagnostics and Git calls those changes affected. The regression tests also check that stable inputs still reuse a pass.

## 0.4.1

Nothing needs converting, but three things behave differently, under their own heading below. `fastgate gate` runs a project's own commands on its lint, typecheck and check rungs, and a command target can get a fresh database copy. A run uses the machine better from a cold start, a passing case that reports no time is judged, and the read audit says when it may have missed a read. `fastgate export` gathers logs, records and settings into one scrubbed zip. Several wrong results are fixed.

- A `command` target with `rung = "lint"`, `"typecheck"` or the new `"check"` now runs in `fastgate gate` on that rung, inside the gate's lease, and the rung's row lists it under `commands`. Before, such a target loaded and then stopped the gate. Like a test target, it runs when a change selects it, a change to a Git-ignored file it declares included. It answers from its stored pass when nothing it reads changed, and it fails the rung when its command fails. A rung may hold command units alone. The check rung selects its command units from the tree as it finds it when the tests end, against the base the gate began with. `fastgate plan --rung check` plans that rung. `fastgate lint` and `fastgate typecheck` alone still refuse a command unit, and now name the gate.
- A Clippy unit takes `args = ["--target=<triple>"]`, which checks the code for another system under the same stale-build guard as any Clippy unit. When the pinned toolchain holds no standard library for that target, the unit could not run, and the message names the `rustup` command that adds it.
- A `command` target can name `database`, as a Rust target can. The whole command runs on one fresh copy of the database, and each file of a per-file command gets its own. The copy is dropped once the launch's processes have ended, and is never reset or handed on. The launch finds its copy in the variables of the database's `env` and in `DATABASE_URL`, and every other variable that leads to a database is taken away. The command gets what is left of the target's `timeout` once its copy is ready. A command that starts `fastgate db session` or `fastgate wrap-db` itself is refused.
- `fastgate export`, and the live view's Settings › Export page, write one zip of the kept run logs, every row of the store, the home's and the project's config files, the queue records, drafted reports and a manifest. It goes to the Downloads folder, else to the home folder with a note, or to `--to <folder>`. Every file and name in it passes through the report's scrubber, which masks secrets by their key, their label or where they stand, such as after `Bearer`, and gives each project a plain name such as `project-1`. An environment file never goes in. The export only reads, and reads the store from a private copy, so nothing in fastgate's home changes. A failure leaves no half-written zip and exits 3 with FG1032. Review the zip before you share it; the command, its JSON and the page all say so.
- The live view's Runs page lists the newest runs of the project it shows, 1,000 by default, set by `[retention] listed-runs` in the global config (100 to 10,000). Before, it listed the newest 100 runs of all projects and filtered afterwards, so a project with older runs than its neighbours showed none. `fastgate status --machine` still lists 100 unless `--runs N` asks for more, and `commands.listed` in its JSON says whose runs it lists.
- 0.4.0 and older refuse `rung = "check"` (FG2013), `database` on a `command` target (FG6002) and a Clippy unit's `--target=` argument (FG9008). They ignore `[retention] listed-runs` with a warning. Update every machine and CI job that tests a project before you add one.

Three things behave differently:

- A pytest target with `worker-urls-env` now reuses its pass. Each run starts its own worker servers, and the pass key holds the state of the database: its image, server settings, `inputs`, build commands and hooks. So an unchanged suite answers from its pass, and a changed migration runs it again. Before, it ran its whole suite every time.
- A target with `container-images` runs fresh once after the update, because a pass that 0.4.0 stored for it may have been saved for an image that changed since. When such a target has to run, it now gets nothing from the tools' own caches for results made on another image: `go test` gets `-count=1`, added to the project's own `GOFLAGS`, which is kept, and CTest programs run again. A setup step runs under the same rule as the targets that need it.
- A command or per-file target with `database` keeps the variables that lead to a database out of its pass key when no step runs before it, because its launches never see them. So a change to an ambient `DATABASE_URL` or `PGSERVICE` alone no longer reruns it.

Runs use the machine better:

- Shared steps run in a worker process of their own, beside the targets that need none of them, on every platform. Before, every target waited for the steps. The steps hold half the run's threads while a target with no needs is ready, and all of them otherwise. Their environment names their own share, not the whole lease. A fail-fast stop, an abort or Ctrl-C stops the steps too: no later step starts, and the one running is killed.
- A target with a fixed width, such as pytest with xdist, Vitest or a command with `threads`, now starts on half its cap when that much is free. Before, it took the one thread that was free and kept it for its whole run. A capped Rust target that no other target funds starts on half its cap too, instead of waiting for all of it. Half the cap bounds the loss at twice the time either way.
- A Rust target whose cases are done gives its threads back to a target that waits for them, instead of lending them as slots to another Rust target while the waiting one starves. A run lends its spare threads only while no ready target could start on them, and takes them back as soon as one can, so a waiting target is the only thing that stops lending. It never lends a thread the shared steps hold. A drained target lends the slot of a finished case while its slowest case still runs.
- A run admitted shortly after a busy one no longer gets a smaller grant for that run's whole life. When the CPU readings are older than 10 s and the one-minute load would count the run that just ended as outside work, admission takes a second reading a quarter second later and judges the machine on that.
- `fastgate status`, the live view, `fastgate queue` and `fastgate queue why` read the stored CPU readings once and never wait for a fresh one. Before, on a loaded machine with old readings, each look slept a quarter second, and the queue commands held up every admission meanwhile.
- Targets that write one Cargo output folder share their build threads even when they differ only in a Cargo variable that does not choose the folder, such as a profile or terminal setting.
- A worker waiting for memory stops waiting as soon as the run stops. Before, a fail-fast stop could leave the run waiting until the start deadline, an hour by default.

The read audit (`fastgate check --reads`):

- It lists the checkout before the target starts, and watches every folder that holds a regular file, up to 65,536 folders. An ordinary run on Linux watches up to 4,096. Discovery stops at 262,144 folders. Past either limit, the counts are lower bounds and the audit says it is incomplete. The JSON gives the totals by top-level folder (`folders`, `roots`), whether discovery stopped early (`discovery_truncated`), and whether an event queue overflowed (`lost_events`).
- It reports itself incomplete when a folder's listing changed around the launch, a watch was removed, a part is missing, or a later write could hide an input. Before, such an audit could read as complete.
- When the ignored folders hold more than 50,000 entries, too many to key, the audit keeps watching. It lists what the target opened as `unclassified`, says it is incomplete, and suggests no exclusion for those paths. Before, it stopped watching.
- It also watches a leaf that may never reuse a pass, such as one with `cache-inputs = "never"`, one that calls Docker with no `container-images`, or one whose `launcher` ends in `{args}`. Before, the audit left such a leaf out.
- An audit of a target with pytest worker databases is admitted as a run. Inside `fastgate queue exec`, it now stops with FG8011 before it starts the database pool, instead of starting it on a grant it does not own.

Wrong results fixed:

- A passing case that reports no time of its own is held to a proved bound by the rule a timed case gets: its own process's wall time for a Rust case, its suite's closing time for a doctest, and the budget its kept pass was proved under for a kept CMake program. Within the budget it passes, and over it, it ran over its budget, as a timed case does. Before, such a case over the budget was left unjudged, so the whole target read as could-not-run though every case passed. A Rust case that prints more than one libtest summary, from test binaries it starts itself, takes no time from them, so a child's short summary never stands for a case that ran over its budget.
- A Git-ignored file that a test target counts now also selects the native typecheck unit that follows the target, which then checks its whole scope. Before, the gate could pass with a type error, even from a cold start.
- A change to a native tool's own config, such as Ruff's, now selects the command units that follow that tool on every rung.
- The check rung compares the tree with the commit the gate took as its base when it began. Before, a commit made while the tests ran could hide its own files. A base that is no longer an ancestor of HEAD is a fault.
- Targets join one Cargo build only when all their selected parts wait for the same shared steps. Before, a target that started beside the steps could build a part before the steps made what it reads, and a later case read that build.
- A worker that ran every shared step and then failed for a reason of its own now ends the run with its error. Before, the targets could read the steps' files, and the run could end green.
- On Ctrl-C, a reused target whose inputs the run could not check again is reported unjudged, because a target still running may have changed what it read. The targets that finished keep their results, even when a worker outlives the interrupt's grace.
- A non-UTF-8 environment variable no longer stops a command or per-file target. fastgate asks Go for its flags with only the variables Go reads. A Go command still stops when one of those is not text, and any other command carries on.
- When a Go version-manager shim cannot report Go's flags, a command that never starts Go now runs, with a warning, instead of stopping. A direct `go` call, or a script seen starting Go, still stops.
- On Windows, a junction or a symbolic link counts by every hop, as a link does elsewhere, and one whose destination fastgate cannot trace keeps the pass out. A cloud placeholder or a deduplicated file counts as a plain file, read through the normal handle once that handle is proved to be the same file.
- When an earlier `PATH` entry for a tool leads into a folder fastgate must not read, the lookup refuses to key the pass instead of keying a later copy of the tool. A `PATH` folder that cannot be searched, for lack of permission or because it is not a folder, counts as a proven miss.

Database suites:

- A test database's hooks start from what their launch starts from: the run's variables, `FASTGATE_RUN_DIR`, the lease and the tidied `PATH`, and nothing else in strict mode. A target's own variable hides an inherited one of the same name before either is judged.
- A copy whose drop or setup fails is cleaned up once more at once, a failed creation on a new connection. A second failure stops the target's copies, so a later launch is refused at once instead of waiting for room until the target's deadline.
- Prepared transactions that a launch left in its copy are rolled back before the before-drop hook runs, and again before the drop, so a hook no longer waits on their locks for good.
- A cleanup after a crash gives its hooks the environment the run's launches had, not the collector's own. A secret is kept only as a keyed hash, and a hook gets the collector's value of it only when the hash proves it is the run's. A value that is missing, different or not text is named, never shown, and then no hook runs and the copy stays.
- A hook's log, a failed hook's notes and a command's JUnit rows hide every secret the run's logs hide.
- Listing a Rust database target's tests reaches no database. A literal argument that only contains the words `db session` is no longer refused as opening a session.
- A template is keyed by the migration tool its build actually starts, found on the build's own `PATH` or through a version manager, so a tool upgraded in place builds a new template.
- Each lookup, confirmation and publication asks a database's state afresh, so a tag that moved to another image during a run is seen.

The live view: every page has one empty row under its title, and Analytics' tabs line up over the days. The Settings page offers `retention.old-builds-after-days` and `old-builds-keep` only in the global file, and a project file that sets one gets FG2018, which names the global file.

Inside fastgate: the skill covers command units on every rung, `database` on command targets, the export and the keys older versions refuse.

## 0.4.0

Nothing needs converting, but two things behave differently, under their own heading below. `fastgate merge` lands a branch with one gate, unchanged runs reuse more of their passes, a run that started narrow grows when threads free up, the longest work starts first, and several wrong results are fixed.

- `fastgate merge <branch>` lands a branch with one gate. It finds the merged tree with `git merge-tree`, which touches no checkout. It then moves the branch to the merge commit in the branch's own checkout, so the gate builds where the branch's builds are warm. It runs the project's `version` command, if `[merge]` names one, commits what that changed, and runs `fastgate gate --all --exact` on the result. Only then does it move the receiving branch, in one ref update that it never undoes. A red gate (FG3026), or a gate that could not run in full (FG3028), leaves the merge on the branch: fix it there and run the merge again, which reuses every pass. One merge lands on a repository at a time. `--dry-run` says whether the branch merges cleanly and changes nothing. It needs git 2.38 or later. On Windows it refuses before it reads or writes anything (FG3032), and `--dry-run` works.
- `[merge]` takes `into`, the branch that receives a merge (else `origin/HEAD`), `version`, a command with `{base}` for the receiving branch's commit, and `after`, a command run once the merge landed, with `{commit}`. Each command is a list of words, not a shell line. fastgate never sets a version or pushes by itself.
- `fastgate gate --exact <commit>` gates the checkout only while HEAD is that commit and nothing is uncommitted or untracked. Else it exits 3. The commit must track the project's config, each link on the way to it and its included files. When `fastgate.local.toml` or `.fastgate/local/` defines or changes a target, a boundary or `[gate]`, the gate warns and names each one (FG2058), and `fastgate merge` repeats the warning in its report.
- A native Bun target can choose its files with `test-files = { patterns = [...] }` in place of `paths`. Patterns apply in order, a leading `!` removes a match, and the last match wins. The runner selects files Git tracks or would add, stops when nothing matches, and gives Bun the same sorted list that counts in the pass key. `bunfig` names a config file that counts in the key, and Bun gets it explicitly. Extra `args` beside `test-files` can change which files Bun runs, so such a target runs fresh with FG6044.
- A Vitest target can set `runtime = "bun"` to start its installed Vitest with Bun. The default is Node. The runtime and the Vitest version count in the pass key.
- A TypeScript config whose `extends` names a package, such as `@tsconfig/node20/tsconfig.json`, is resolved as the compiler resolves it. The package files and manifests it looked at count as the unit's inputs, so a new nearer package or a changed redirect reruns it. Before, the typecheck unit stopped with FG9004.
- 0.3.4 and older refuse the new keys `[gate]`, `[merge]`, `[cache.data-names]`, `test-files`, `bunfig` and `runtime`. Update every machine and CI job that tests a project before you add one.

Two things behave differently:

- `fastgate gate` no longer passes when the config has no unit for its lint or typecheck rung. That rung is now `could-not-run`, and the gate exits 3 with FG9014. Before, it passed with a warning, so a merge gated on it could land unlinted code. A project that has no such unit on purpose writes `without = ["lint"]`, `["typecheck"]` or both under the new `[gate]` table. The rung is then `no-work`, and the verdict line names it as left out. A listed rung that has a unit stops the load with FG2013. `rungs_without_unit` in `--json` lists both kinds. The skill's Go, CMake and .NET templates leave out both rungs, and its Rust workspace template leaves out typecheck, because Clippy already compiles every crate.
- When one target fails and fail-fast stops its sibling targets, a sibling launched as a command (a script, pytest, Vitest, Bun, `go test` and the like) now gets `SIGTERM` on Linux and macOS and up to 10 s to clean up and exit. Then fastgate kills what is left. The wait ends the moment the process tree exits, and siblings stop in parallel, so a suite that ignores `SIGTERM` adds at most 10 s to the run. Before, siblings were killed at once, and a suite's own cleanup never ran, so it could leave containers behind. fastgate's own Rust case runners still stop at once, and on Windows stopped siblings still end at once.

Unchanged runs reuse more:

- fastgate now parses the shell and JavaScript or TypeScript scripts a target reaches, with brush-parser and Oxc, so it knows which words start programs. A word that makes a target run fresh, such as a container engine, a Git comparison or a last-failure flag, no longer does so when the parser proves that use is only text: an `echo`, a `printf` or a literal error message, seen whole in one file. Every other use still counts. A target's inputs are still everything the old scan found plus every launch the parser finds, so a launch the parser misses costs a rerun, never a stale pass.
- `[cache.data-names]` lets a project say that an exact filename in a script is data, not a program, such as a file named `build` that a script only copies: `"scripts/copy.ts" = ["build"]`. The file stays an input. `fastgate why <target>` names the declaration it used, and `fastgate check` warns with FG4025 when a declared file or word goes away.
- A Rust part with no steps that shares one Cargo build with other parts now takes its starting snapshot before the build begins, so it stores a pass. Before, it ran again on every run.
- A target inside a test boundary whose ignored folders hold a file link, such as `node_modules/.bin/oxlint`, can reuse its pass. The link counts by its text, each link on the way and the bytes of the file it reaches, when that file lies in the target's inputs or in the same ignored tree. Before, the target ran fresh every time, and `fastgate check --reads` stopped with FG2055. Any other link, one that leads elsewhere or nowhere, still keeps the pass out.
- The variables systemd sets for one start of a service, for its service protocol and for its pressure watch, such as `NOTIFY_SOCKET`, `LISTEN_FDS`, `SYSTEMD_EXEC_PID` and `MEMORY_PRESSURE_WATCH`, and the login names `XDG_SEAT` and `XDG_VTNR`, leave the run's environment and its key. So a run started from a new service or session no longer misses every pass. A test no longer sees them. Folder and hook variables, such as `STATE_DIRECTORY` or `EXIT_STATUS`, stay, because a test may read them.

Runs use the machine better:

- A `fastgate run` that started on fewer threads than its targets can use takes more when another run gives threads back and no run waits for them, up to what its first memory grant covers. Targets that start later use them, and so do the cases of a running Rust target. A command that already runs keeps the threads it started with. The queue learns of freed threads from file events, not by polling. This fixes the known issue in 0.3.4, where a run that started narrow kept that width while the machine sat idle.
- Ready targets start longest first, by the median time of their recent full runs. Ties and targets with no history keep their order. The Rust runner still starts the cases that failed last time first, and then the longest ones.
- While other work needs the cores, a target that talks to a database or a container gets the CPU it used on its past runs, rounded up to a whole thread, instead of its full thread count. It still gets threads that no one else claims.
- When the fastgate command that started a run dies, such as when an agent's time limit kills it, the run's tests and builds are killed at once. Before, they could run on after it. You need not cancel the run before you start again.
- A run starts sooner. Target workers get the tool versions the coordinator already asked for and check the tools' stamps instead of asking again. The queue no longer sleeps a quarter second to sample the CPU before it admits a run. Workers reuse the checkout look and the snapshots the coordinator already took, and still catch an edit made in between. A Go worker uses the coordinator's `go list` answer once the stamps of `go.mod`, `go.sum`, `go.work`, the vendor list and each package folder match.

What a run reports:

- When ignored inputs differ from the verified pass, `fastgate why <target>` names up to eight ignored files that were added or changed, and the run that supplied the pass. It counts removed files, and files the redactor hides, without naming them. In JSON they are `cache.changed_ignored`, with `origin`, `removed` and `protected`. Warnings, hints and saved reasons leave protected names out too. On Linux, `fastgate cache status` counts this evidence as traces, and `fastgate cache prune --apply` keeps it within the trace budget.
- `fastgate why` keeps every independent reason a target ran, and every route to a shared script, not just the first one found.
- A Vitest, Jest or Bun `launcher` that ends in `{args}` now gets an informational FG6043 in its cache note, which says to use the native runner to reuse passes.

Database suites:

- A run's private database server, made for that run alone, is removed whole once the run's tests have ended, also when a suite stopped before its teardown left databases behind. Before, the server could stay, with its memory still charged. A shared server still has to prove itself empty.
- A database that a pytest-xdist worker names after its copy, such as `<copy>_gw0`, no longer counts as a copy that lost its lease. Before, a suite stopped before its teardown left such a name, and the run's close, the starter's recovery and `fastgate db gc` failed on it for good.
- When the run's private database servers cannot be removed after the rungs, the gate and the run keep the verdicts that finished and add the cleanup error beside them. A green result exits 3, and a red one stays red. Before, a cleanup failure replaced the whole report, and every rung read not-run.

Wrong results fixed:

- Under `--changed`, a change to a test database's migrations, seed, build script or hook scripts now selects every target that uses that database, wherever the file lies. Before, a change outside the target's own paths could leave it out, so `fastgate gate` could pass without running it. A Rust target narrowed to the changed packages runs all of them when the change builds its database.
- A script that computes the name of the program it starts now keys on the whole checkout: tracked, untracked and ignored files alike. FG4024 names the line. Before, such a target could reuse a stale pass after an edit outside its boundary. A computed program that reads state outside the checkout needs `cache-inputs = "never"`.
- A `tsc` error in a file reached by `../` from the tool's folder, such as a sibling package inside the checkout, is now read as a finding with its path. Before, fastgate dropped it.

Inside fastgate: the pass lookup parses scripts with brush-parser 0.5.0 and Oxc 0.163.0, the queue reacts to freed threads through notify 8.2.2, test helpers read a child's output while they wait for it, and the skill matches the program, with every template passing its gate.

## 0.3.4

Nothing needs converting, but two things behave differently, under their own heading below. A run hands back the threads it cannot use, one command can take the machine's full width, fastgate runs more database suites itself, pytest-xdist included, and several wrong results are fixed.

- `--set reserve.cpu=`, `--set reserve.memory=` and `--set reserve.memory-floor=` change the reserve for one command, with the values `[reserve]` takes, such as `25%` or `16GiB`. By default fastgate keeps a quarter of the threads free. On a machine kept for one job, `fastgate run --set reserve.cpu=0` lets the run take the machine's full width. Grants of other runs, the project's `[share]` and the process's own limits still apply. `gate`, `lint`, `typecheck`, `check`, `queue exec` and `db session` take the same flags. The override changes no pass key.
- Only the home config can keep `[reserve]`. A project file that sets it stops with FG2038. `fastgate config show --set reserve.cpu=0` names the flag as the source. `run --json` has the settings in force as `reserve`, and the grant as `admission`: the run that owns it, its threads and bytes, and the reserve and floor that applied. A fully reused run needs no grant and has `admission: null`.
- Once the queue has a full CPU sample of a running run, it lends the threads that run leaves idle to the next run. Until then it counts the whole grant. Memory stays charged in full.
- The memory reserve counts once. Before, a run had to fit under a budget that already left the reserve out, and then leave the reserve free again on top, so runs waited for memory the machine had.
- As its targets finish, `fastgate run` hands back the threads its remaining targets can never use, so a waiting run starts sooner. It keeps its memory. `fastgate queue` shows the smaller count.
- While a wide target waits for threads, a shorter ready target that should end before the running ones uses the spare threads.
- When the targets left after reuse all `needs` the same steps, the run does those steps once and then starts the targets side by side, each with a private copy of what the steps staged. Before, each target's worker ran the steps again. A target whose inputs changed while the steps ran is blocked and stores no pass. Steps that write shared outputs still run per target, and staged links or pipes make the targets take turns.
- A request inside a run, such as `fastgate queue exec`, that asks for more threads than the run still holds stops at once with FG8006, instead of waiting for threads the run gave back.
- Rust builds are not placed in RAM while that tmpfs has less than a fifth of its inodes free, because tmpfs can run out of inodes while it still has bytes.

Two things behave differently:

- `threads` on a `command` target is now the most threads it gets, not an exact reservation. Ready commands split the spare threads evenly, and a command no longer waits for its full count or stops inside a smaller enclosing grant. A command that passes its own fixed count to its tool should read `FASTGATE_LEASE_THREADS` instead.
- The verdict line says `idle 6%` where it said `waiting 6%`, because the number is the time no process of a target used a CPU, which includes lock waits. A script that reads the word should read `idle`, or better `idle_ms` on each target in `run --json`. `waiting_ms` stays there as the same number for older readers.

What a run reports:

- The verdict line also names the time spent waiting for Cargo's lock, the longest wait inside the run for threads or a serial turn (`longest in-run queue`), and on Linux a sampled file lock with its waiter, its holder and the target holding it. `run --json` has them on each target as `in_run_queue_ms`, `in_run_queue_reason` (`setup`, `threads` or `serial`) and `file_lock`.
- `fastgate queue why` also explains a run that holds its grant but waits at the resource check before it starts.
- `fastgate doctor` no longer proposes RAM builds on a machine or cgroup with less than 32 GB of usable memory, and caps the `[ram] budget` it proposes at 6 GiB below 64 GB, 16 GiB below 128 GB and 32 GiB above. A budget you set yourself still wins.

fastgate runs database suites itself:

- A `pytest` target can give each pytest-xdist worker its own PostgreSQL server (Linux, with Docker). Set `database` to a `[database.<name>]` with one shard and no copy hooks, `worker-urls-env` to a free variable name, and `split = false`. fastgate sets the controller's `DATABASE_URL`, puts one URL per worker in that variable, separated by spaces in worker order, and sets the worker count from the run's grant, so `args` may not set it, as `-n` or `--numprocesses` would. The workers inherit none of the controller's libpq settings. The target runs its whole suite fresh every time, and refuses `cache-inputs = "declared"`.
- A Rust target can run whole modules: `case-prefixes = ["api::", "storage::read::"]`, beside `lib`, `bins`, `tests` or `test`. The paths start at the harness root, may not overlap, and each must match a case. `--filter` can only narrow them. The setting counts in the pass key.
- `[database.<name>]` takes a `before-rename` hook. It runs once on a fresh copy before its template schemas get their new names, so the project can register the planned names. It needs ordinary, unpooled copies, and a failed hook stops the handout.
- A copy hook can set `expand = "copy"` or `expand = "schema"` to fill in `{database}`, `{schema}`, `{owner-pid}` and `{owner-birth}` in its arguments, once per copy or once per schema. `{{` and `}}` give literal braces, and a misspelled word stops the load with FG2013. Hooks also get `FASTGATE_DB_WRAPPER_BIRTH`, the owner's Linux start time, beside `FASTGATE_DB_WRAPPER_PID`.
- A Vitest, Jest or Bun `launcher` that ends in `{args}` runs the project's own test command and hands it the paths, the reporter and the flags fastgate would give the tool. The command picks its own files, so the target always runs fresh and says why. For Bun the command also schedules the files. It takes no `executable` and refuses `cache-inputs = "declared"`.
- A database container's memory is charged to the run's queue grant, kept out of the test runner's own memory limit, and stays charged until the container is gone. When a worker is killed, its starter retires the worker's private servers. If the starter died too, `fastgate db gc --stop` from the same home removes them. A cleanup that cannot be verified stores no pass.
- A copy whose setup fails hands back its connections at once, and each case's connection pool is sized from the shard and the granted width, so targets that share a small server leave room for each other's cases.
- 0.3.3 and older refuse the new keys `worker-urls-env`, `case-prefixes`, `before-rename` and `expand`. Update every machine and CI job that tests a project before you add one.

Wrong results fixed:

- The built-in Rust runner starts test programs itself, outside Cargo, so they did not get the `[env]` table of the project's `.cargo/config.toml`, and a test that reads such a variable could fail under fastgate and pass under `cargo test`. The runner now reads `[env]` from the Cargo config files that apply, with `force` and `relative`, when it lists the cases and when it runs them. A variable the target's environment already sets wins unless `force = true`, and fastgate's own `FASTGATE_*` variables are never replaced. The names of the variables that apply count in the pass key, so such targets run once more after the update.
- On Linux, no pass is stored when the kernel records an out-of-memory event anywhere under the run, even when it killed nothing, because a program that got past a failed allocation and exited 0 does not prove the work passes with enough memory.
- No pass is stored when another checkout is moved into the run's folder while the run goes on. Before, the new checkout's matching config and paths were enough to store passes.
- A target that reaches Python through a pyenv or mise shim, or through `uv` named by its full path with `UV_PROJECT_ENVIRONMENT`, now keys the environment that really runs, so an edit to a package installed there reruns it. Before, it could reuse a stale pass. Shim names with a dot, such as `py.test` and `python3.12`, are followed too, and a copy beside rustup counts as a rustup proxy only when its bytes match.
- On macOS and Windows, a killed run no longer leaves its shared step outputs locked. The lock is now one the system drops when the process ends. Before, the next run stopped until someone removed the claim file.

Known issue: a run that waits more than ten seconds for threads starts with whatever is free, even one thread, and keeps that width when threads free up later, so on a busy machine a run can crawl while the machine sits idle. 0.3.3 has it too. The next release fixes it.

Inside fastgate: fewer repeated calls to Cargo (`cargo -vV` once per phase), Poetry and systemd during a run, reused snapshot digests, one shared copy of code that was copied, steadier CLI tests, and the exec and queue tests on a real Windows runner in the release workflow.

## 0.3.3

**This release changes where a project's config lives, and a 0.3.2 config no longer loads.** Run `fastgate config migrate` once in each project and commit the files. The live view says what each target of a run does and what a run used, and no test runs twice by accident.

- `fastgate.toml` holds only the settings of the whole project. Each boundary has one TOML file, `.fastgate/boundaries/<name>.toml`, named after it: its paths, `uses`, `ignore`, `env`, `wrap` and other settings, and one `[target.<name>]` for each target that tests it. A target there no longer says `boundary`.
- `.fastgate/.fastignore` holds the paths every boundary leaves out, one per line, with the rules of a `.gitignore` at the project root, `!` included.
- Gone, with no support left: `[boundary.<name>]`, `[target.<name>]` and `ignore` in `fastgate.toml` and its includes, `.fastgate/boundaries/<name>/settings` with the words `fastgate.file` and `fastgate.settings`, and `.fastgate/targets/`. A project that still has one stops with exit 2 and FG2057, which names `fastgate config migrate`.
- `fastgate config migrate` converts a project in place, also one with settings files and a targets folder. It keeps every comment, and writes nothing unless the new files set exactly what the old ones set. `--dry-run` shows the change first. A target of the old `.fastgate/targets/` gets `selection = "opt-in"`, which it had without saying so.
- fastgate does not start when a boundary or a target is defined twice, and names both places.
- `fastgate init` writes one file per boundary. `fastgate init --print` prints them all, and `init --json` has them as `boundaries`.
- `fastgate config schema --boundary` prints the JSON Schema of a boundary's file. `fastgate config schema` now covers `fastgate.toml` alone.
- `fastgate check --reads` prints its lines for the boundary's own file. In `--json`, a line's `section` is empty when the line goes at the top of that file.
- In the live view, a setting of a boundary or a target is saved in that boundary's file.
- 0.3.2 and older cannot read the new files. Update every machine and CI job that tests a project before you convert it. The stored passes of a project start again once, because the config is part of their key.

The live view:

- Details lists every target of a running run with its state (queued, building, running, passed, failed), its time so far and its usual time. The list then says `5 targets`, not `several targets`. Named limits: on macOS and Windows, and for a run of 0.3.2 or older, the view still says `several targets`.
- Details of a finished run says where its time went, the threads it kept busy on average and the share that stood idle, its memory on average and at most, what it wrote, and each target with its time, what it used and what a reused pass saved. The last runs of the same targets come after that.
- Details scrolls, with the wheel over it or with `J` and `K`.
- The mouse over a bar, a target, a last run or the machine's chart says exactly what it shows.
- A run now keeps two more numbers: the memory each target held on average and the threads the run was given. `fastgate run --json` and `status --json` have them as `average_bytes` and `grant_threads`. Runs from before say `not recorded`, and memory on average is kept on Linux only. 0.3.2 still opens the same store.
- `status --json` and `queue --json` have `targets` on a running run: the name, the state and the times of each.

No test runs twice by accident:

- `fastgate run <boundary>`, `fastgate run --all` and the full gate's test rung run the parts of a `parts` target once, inside that target. Before, they ran each part a second time on its own. They now also leave out a target whose `covered-by` names one that runs, as `--changed` did. `left_out` names each with `covered by <target>`. A target typed by its name still runs, unless it is a part of one that runs, and `--case` selects as before.
- When two targets of one run judge the same case, the run says so: `9 cases, 6 overlap`. `run --json` and `status --json` have the number as `cases.overlap`, and the live view shows it for a finished run. Both targets still run, because they can differ in features, variables or services. Named limit: a run still going on shows no overlap.
- `fastgate check` warns with FG4023 when two test targets have the same runner, folder, tests and settings, and suggests `covered-by`.
- `fastgate plan --json` has `also_owned` for each path: every other boundary that owns it, with the glob that matched.
- Two lint, format or typecheck units that ask for the same check over the same files run the tool once, and both report its result. `shared_units` in the JSON names them.

## 0.3.2

The live view and setup, rebuilt, and fastgate updates itself. 0.3.1 was never released; its changes ship here. No config change: a 0.3.0 config loads as it is.

- `fastgate update` installs the newest release in the place of the installed one, after the same SHA-256 check the installer makes. `--check` only says what there is, and a version, as in `fastgate update 0.3.1`, installs that one, also an older one. A failed update leaves the program as it was. Named limit: on Windows it installs nothing yet; it names the release's page and the file to download there.
- fastgate looks for a newer release at most once a day, beside a run that a person started on a terminal and in the live view, and says so in one line. Agents, scripts, CI and JSON output never start it or see it. `general.check-updates = false` in the machine's `fastgate.toml` turns it off.
- The live view has the same under Global, General, Updates: the daily check, a check now, and the update.
- The installer shows its download as it goes. Run by a coding agent, it asks nothing and prints what it did.
- `fastgate setup` is a set of pages with a picture for each choice: the cores tests may use, the memory Rust builds may take against the whole machine, the space for stored passes (which can be turned off), the clean-up of old Rust builds, and the theme. Each page has a row to type your own value. Arrows, WASD, hjkl and the mouse all work, and Back returns to an earlier page. Its last page opens the live view.
- Old Rust builds are cleaned by two settings: `retention.old-builds-after-days` (0 turns it off, up to 30, default 2) and `retention.old-builds-keep`, the copies of a crate kept (1 to 32, default 8). The old `clean-old-builds = false` still loads as `old-builds-after-days = 0`, with a warning that names the new key.
- The live view (`fastgate tui`) starts in its menu: the arrows go through the pages, Enter goes into a page, whose arrows move its rows, and Esc comes back out. A click opens a page or selects a row, a second click opens it, and the wheel scrolls. Because the view takes the mouse, hold Shift to select text in it.
- The live view has a Settings section where every setting can be read and changed: what is in force, Global (General, Test, Resources, Storage, Remote, Experimental and Languages), Project and Project local (boundaries, targets, rules, and the project's config files, each opened read-only), and Integrations. A setting opens in a centred box over a dimmed page.
- A setting opens in a large box that scales with the window, and its options, bars and sliders scale with it. `fastgate setup` takes the same roomier pages where the window has room.
- A Details section shows the selected run, with its time even when it failed. Analytics' tabs are chips, and the machine panel reads fastgate, in use and total.
- A boundary's settings file (`.fastgate/boundaries/<name>/settings`) is written and read as the project's own.
- The machine queue lives in `~/.fastgate/queue/`, inside fastgate's default home, not in a separate `~/.fastgate-queue/`. It stays one queue per user whatever home a run uses. A 0.3.0 and a 0.3.1 running at once on one machine do not see each other's runs, so update every checkout's fastgate together; `~/.fastgate-queue/` can be deleted once no 0.3.0 runs.

## 0.3.0

**This release changes the config, and a 0.2 config no longer loads.**

- A project now needs a `fastgate.toml`. Without one, every command except `init`, `help` and `version` stops with exit 2 and names `fastgate init`.
- Each test target names one boundary: a named group of project paths, declared as `[boundary.<name>]` with `paths`, and named in the target as `boundary = "<name>"`. A 0.2 config has no boundaries, so 0.3.0 refuses it with FG2047 and says what to add. `fastgate init` writes boundaries from the project's layout, and `fastgate help config-files` shows the shape.
- A reads table (`.fastgate/reads.toml`) adds inputs to a target and no longer narrows its pass inside its boundary. In 0.2 an edit to a file that no test imports kept the pass of a Python or web target with a table; now an edit to any code file in the boundary runs its tests again. Split the boundary to keep such edits apart.

What boundaries give you:

- An edit runs the tests of the boundaries that hold the changed path, and of the boundaries that use them. An edit outside every boundary, or to a README or other docs inside one, runs nothing and keeps the stored passes.
- `fastgate run <boundary or target>…` runs those, and `fastgate run --all` runs every test target.
- A file Git tracks counts wherever it lies, also under a name such as `vendor/` or `build/` that fastgate leaves out when Git does not track the file. Only documentation is left out. `docs = "include"` under `[boundaries]`, or in one boundary, counts it too.
- A boundary with long lists can keep them in a file of its own, `.fastgate/boundaries/<name>/settings`, and `fastgate.toml` says which keys live there.
- A link to a folder counts by the files behind it, so an edit behind a link in a boundary runs its tests again.

How a pass is checked:

- A pass rests on two looks at the files a target counts, one before its run and one after. A counted file that changed in between stores no pass, and the message names the file.
- On Linux, while a test runs fresh, fastgate also watches the files Git ignores that the target does not already count. One that a test opened and that did not change counts by its content from then on, and FG2048 names it with the line that declares it. One that a test read and that changed during the run stores no pass, and FG6038 names it. A file a test only writes costs nothing.
- A tracked doc that a test reads and that no config line names is not counted. `fastgate check --reads <target>` runs the target once under a watch of the whole checkout, stores nothing, and prints every file the tests opened that the pass does not count, with the `include` or `reads` line that counts it and the file that line belongs in.
- A pass remembers the ignored files it counts, so `fastgate run --changed <ref>` runs a target after an edit to one of them, although Git shows no such edit.
- A file a test writes again with the same bytes keeps its pass once the target's `rewrites` names it, by its path or by a glob. One message names every such file and prints the line to commit. The line names up to 8 files each by its path, and folds a folder into `<folder>/*` only where Git lists no other file in it.
- A file that a run creates and that the target's `rewrites` names stands as the run left it, so the next run reuses the pass. It stays counted by its content: an edit to it runs the tests again.
- When a fresh run leaves behind other ignored files or empty folders that its pass counts, FG6042 names them: the pass holds the files as they were before the run, so the next run counts them and runs once more. `[cache] exclude` settles it where no test reads them, and `rewrites` where the target writes them.
- An empty folder under a tool's cache name, such as the `.benchmarks` that pytest-benchmark makes, counts for nothing.
- `fastgate explain <code>` ends with the page of the fastgate skill that walks through the fix.
- On Windows, a checkout that turns line endings into CRLF reuses passes as an LF checkout does.

Known limits of 0.3.0:

- A link to a folder that lies inside a folder the key leaves out by name, such as `data/dist/link`, and that leads outside the checkout or to an ignored folder, counts only by its own text. An edit behind it keeps the pass, and no warning names it yet.
- A test's programs are not compared before and after the tests. Another build that makes a test's program again in a shared build folder while the tests run is not noticed. The same holds in 0.2.
- A new ignored file that matches a `reads` or `include` glob is seen by a full run and by the target's next lookup, not by `--changed`.
- An ignored file that no config names, edited with its size and write time kept, can still be answered by Go's own saved results. The same holds in 0.2.
- The run after one that left counted ignored files behind says `changed: ["ignored files"]` and names no file. FG6042 on the run before names them.
- Two builds of the same version share their stored passes. A binary built or patched locally can so answer from a pass that another build of that version stored. Give such a build its own `FASTGATE_HOME`.
- The four tests that run the real .NET SDK have not run: they need packages from NuGet, and the test harness gives a test no network. The .NET runner is tested against a stand-in for `dotnet` only.
- On macOS and Windows nothing watches the files a test opens, so the committed config stands alone there. FG2052 says so once per project.

Also:

- `--config` or `FASTGATE_CONFIG` through a linked folder works for Rust targets. Before, every such run stopped with "could not verify Rust config". The project root is now the resolved folder, whatever path named the config.
- `fastgate init` never writes `.fastgate/**` into a boundary's `paths`, also when the project's `.fastgate/` folder is there before it runs.
- A changed ignored file is read once, not again on every run, and two targets with different boundaries no longer make each other read their ignored files again.
- A test that runs out of memory no longer takes fastgate's cleanup with it: the kernel now picks the test's processes before fastgate's own launcher.

## 0.2.1

The first public release.

- Runs Rust, Go, pytest, Vitest, Jest, Bun, CTest and `dotnet test` targets, and any other command.
- An unchanged target answers from its last pass, also in another worktree. After an edit, Rust and Go run only what the edit can reach.
- `fastgate init` writes the config from the project.
- One queue shares the cores and memory between every run on the machine.
- `fastgate gate` runs lint, type checks and tests in one go.
- Files for Linux, macOS and Windows on x86_64 and arm64, and `install.sh`.
- An agent skill, as a Claude Code plugin and for other agents.
