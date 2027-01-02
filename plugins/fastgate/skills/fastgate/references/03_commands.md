# The commands that check a change

Project commands look for `.fastgate/fastgate.yaml` from the current folder upward. `fastgate <command> --help` lists every flag and exit code. `fastgate help --json` prints every command, flag, default, example, exit code and variable of the installed version, and `fastgate help <command> --json` those of one. Look a flag up there before you use one that this skill does not name, because the program describes its own version.

- **Names.** A check is called `<boundary>.<check>`: `api.unit`, `api.lint`, `web.typecheck`. A boundary's name alone means all of its checks that run without being asked (leaving out those with `when: asked` and naming them in one line), and a short name such as `unit` works on its own when only one check in the project has it. Boundaries of one language that share a root share one lint, called `lint.<root>`, such as `lint.crates`; `api.lint` finds it too. In messages, a *target* is a group of tests or a `custom`, and a *unit* a lint, format or type check. In `--json`, `targets` lists them all, each with its `kind`.
- **`--set key=value`** changes one setting for one run, in the words of the files: `--set checks.case-limit=5s`, `--set api.unit.limit=20m`. `--case-limit 5s` and `--limit 20m` are short for the whole run.
- **`--config <path>`** names another `.fastgate/fastgate.yaml`.
- **Variables of the shell** change commands without a flag: `FASTGATE_CASE_LIMIT`, `FASTGATE_LIMIT`, `FASTGATE_CONFIG`, and `FASTGATE_HOME`, the folder in place of `~/.fastgate`. Look with `env | grep FASTGATE_` when a command does not do what this skill says.

## Run in another folder or worktree

These two options work on every command. The result is the one after `cd`: the same config, and passes are reused both ways.

- `--dir <folder>`, short `-C`, acts as if fastgate had been started in that folder. A folder that is not there exits 2 (FG1001).
- `--worktree <name>` takes the worktree that has the branch `<name>` checked out, or whose folder has that name. A name that fits no worktree (FG3010) or two (FG3009) exits 2 and lists them.
- A relative path in another option counts from the new folder, as with `git -C`.
- If a single edit to a recipe input reaches a whole Rust group, `plan --changed HEAD` can name the recipe. A fresh run can add a count, for example `24 tests ran. page.txt reaches every package in app.unit through recipes: [assets]`. See `wide_selection` in JSON. Check which packages read the output before narrowing the group.
- A failed check can report FG6034 when a file it started with changed or went away. A new file alone gives no warning. Rerun on the current files. When a shared service was killed for memory, look for its affected checks together before investigating individual cases.
- Every command that fastgate prints, such as `rerun:` and `next:`, carries `--dir` with the full path, so it works from where you stand.
- The verdict line names the checkout, such as `in slot-3 (my-branch)`.

## Which changes a run sees

`fastgate run` and `fastgate plan` take the whole project. `--delta <ref>` narrows them to what the changes since the merge base of `<ref>` and `HEAD` reach, committed or not:

| To check | Use |
|---|---|
| everything; what did not change answers from its last pass | `fastgate run` |
| the work of a branch since `main` | `fastgate run --delta main` |
| only the uncommitted changes | `fastgate run --delta HEAD` |

- `--changed <ref>` is the same flag under another name.
- When nothing changed, `run --delta` exits 0 and says so: `verdict.state` is `no_work` in `--json`. A ref that does not exist is an error.
- A new file that Git would add counts as changed, so you need no `git add` for it.
- `--delta` can miss an edit or a new file behind a tracked link to a file or folder that Git ignores. Name the destination in the check’s `reads`, for example `reads: [generated/input]` for a file or `reads: [generated/**]` for a folder.
- If a link is untracked or filtered out, name the file it points to in `reads` too. A link to a document such as `guide.md` can otherwise miss an edit even in a plain run.
- In a fresh worktree, run the group once before relying on `--delta` for ignored inputs learned in another worktree. Declare those inputs in `reads` to cover the first run.
- The file that this command's own output goes to is no change, as in `fastgate run --delta HEAD > out.txt`, when Git does not track it and it was empty. Put the file of `| tee out.txt` outside the project, because fastgate can't tell who writes it.

## Old commands

`fastgate gate`, `fastgate lint` and `fastgate typecheck` are gone. Each of them checks nothing, exits 2 with FG1039 and names the same call in the new form:

| Old | New |
|---|---|
| `fastgate gate` | `fastgate run --delta HEAD` |
| `fastgate gate --delta main` | `fastgate run --delta main` |
| `fastgate gate --all` | `fastgate run` |
| `fastgate gate --test-all`, `--test-target api.unit` | `fastgate run --only tests`, `fastgate run api.unit` |
| `fastgate gate --git slot-3` | `fastgate run --worktree slot-3 --delta HEAD` |
| `fastgate lint`, `fastgate typecheck` | `fastgate run --only lint --delta HEAD`, `fastgate run --only types --delta HEAD` |
| `fastgate lint --changed main` | `fastgate run --only lint --delta main` |
| `fastgate lint api.lint` | `fastgate run api.lint` |
| `fastgate run api` for the tests alone | `fastgate run api --only tests` |
| `fastgate plan --json` for test readers alone | `fastgate plan --only tests --json` |
| `fastgate plan --rung lint` | `fastgate plan --only lint` |

Two calls still work but take more checks since 0.12.0. `fastgate run <part>` now includes the part's lint, type checks and own checks alongside its tests. `fastgate plan --json` lists lint and type checks as readers too. Keep `--only tests` in scripts that expect the old scope.

Check CI files, Git hooks, scripts and agent instructions for both the removed commands and the calls whose scope changed.

Set `min-version: 0.12.0` in `.fastgate/fastgate.yaml` in the same commit. Before 0.12.0 a bare `fastgate run` took the tests alone. A CI that has the new call and installs an older fastgate would be green without the lint and the types. With `min-version`, the older one exits 2 (FG2035) and names the version to install.

## `fastgate plan`

Shows what a run would check, and why, and runs nothing. Each check has its reasons (the changed path, its boundary, its recipes) and its last time. It takes `--delta` and `--only` as `run` does.

- A project that has no check of the kinds in `--only` gets "nothing to check" and exit 0.
- `--explain <path>...` shows what one or more paths run, including `.fastgate/` config files and scripts.
- Exit 0 means only that the plan was made. `run_exit` in `--json` is 0 when a run would have nothing to check, and null when something would run.

## `fastgate run`

Checks the project: lint, types, tests, and then the project's own checks. A check with no result is never a pass.

| To | Use |
|---|---|
| check everything that runs without being asked | `fastgate run` |
| check what a change reaches | `fastgate run --delta main` |
| also take what has `when: asked` | `fastgate run --all`, or `fastgate --all` |
| take only some kinds | `--only lint,types`; the four words are `lint`, `types`, `tests` and `checks` |
| run one check, also one with `when: asked` | `fastgate run web.browser`, `fastgate run api.lint` |
| run all checks of a boundary, and one more | `fastgate run web api.unit` |
| keep a change to one boundary | `fastgate run web --delta main` |
| run the tests whose name holds a text | `--filter <text>` |
| run a folder or file with Bun, Vitest, Jest or pytest | `fastgate run web.unit --filter player/pack` or `fastgate run api.unit --filter test_parser.py` |
| run several groups | `fastgate run api.unit web.unit db.unit`, in one command |
| run those of several texts, also over several groups | `fastgate run api.unit web.unit --filter <a> --filter <b>` |
| run one test by its whole name | `--case <name>` |
| go on after a failure | `--no-fail-fast` |
| run again what did not change, such as to look for a flaky test | `--no-cache` |
| see Go's build-cache settings | `--why` |

### What a run checks

| Kind | What it runs |
|---|---|
| `lint` | lint and format, and each `custom` with `type: lint` or `format` |
| `types` | the type checks, over their whole code, and each `custom` with `type: typecheck` |
| `tests` | the tests, and each `custom` with `type: test` |
| `checks` | `fastgate check`, then each `custom` with `type: check`, on the tree as the tests left it |

The kinds run in this order under one share of the machine. Lint and type checks never edit a file.

| A kind ends as | Meaning | The run |
|---|---|---|
| `passed` | everything passed | goes on |
| `no_work` | nothing here to check, or the project has no such check | goes on |
| `failed` | a check failed | stops with exit 1. With `--no-fail-fast` it runs the later kinds first |
| `could_not_run` | a check has no result | runs the later kinds, then exits 3 |
| `interrupted` | you stopped it | stops with exit 130 |
| `not_run` | an earlier kind stopped the run | |

- **A narrowed run is no full pass.** After a name, `--only`, `--filter`, `--case` or `--delta`, the last line says what was left out, such as `not checked: every check but api.unit`, and `narrowed` says it in `--json`. Before you hand work over, run `fastgate run --delta <base>` or a bare `fastgate run`.
- **`--no-fail-fast` shows every failure in one run.** Without it, a red test stops the tests that have not started, and a red lint or type check leaves the tests out. With it every check of every kind runs to its end, and the run still exits 1. Use it to repair several things in one go. Leave it out when the first failure is enough, because a run that is red early costs seconds. `checks.fail-fast: false` in `.fastgate/fastgate.yaml` does the same for every run.
- **Code that no tool looked at has a line of its own**, such as `no tool in the project: lint of web; format of web`. The run goes on, and the code is as good as unchecked. So tell the user, and propose the tool. When it is on purpose, write `lint: false`, `format: false` or `typecheck: false` in the boundary, or `gate: { without: [lint] }` for the project.
- **Every changed source file needs a built-in tool that looked at it** (FG9016), in a run that takes lint and types whole: Rust, Python and TypeScript files in lint and type check, JavaScript in lint, and in type check when the `tsconfig.json` checks JavaScript. That holds for a tool that the project has. A `custom` does not count for it, but it is enough in a boundary without such a tool. A passing Clippy counts for both kinds. A Rust file that no `mod` line reaches is never covered: delete it or wire it in. For a gap that the project accepts, use `lint.except` or `typecheck.except` in the boundary. The run says `intentionally unchecked` and shows up to three paths.
- If a tool skips a file and no other check of the kind reads it, the same line names the tool, as in `lint · intentionally unchecked 1 (src/made/bad.rs via rustfmt)`. This alone leaves the check green, including on reuse. FG9016 still stops the run when a changed file needs a pass.
- For a `custom` check, fastgate knows only the command's exit code, so it can't say which files the command read.
- **`not run: web.browser (when: asked)`** names what the run left out, because such a check can be slow or reach a real service. The run can be green without it. So read its command, run it by name when the change needs it, or tell the user that it did not run. `merge` names every such check too.
- **A red check stays in `run --delta` until it is green,** also after a commit, unless the run takes tests alone. When no change leads to it, the run says so: `api.unit is an older failure: not green in this checkout since 2026-12-19 14:32, and no change here leads to it`. Fix it, or tell the user that it was red before. `fastgate run api.unit` over a repaired check ends it. `fastgate plan --delta` leaves older failures out.
- `--max-threads <n>` and `--max-memory <size>`, such as `8GiB`, keep one run smaller than the queue would. Leave them out, because the queue already divides the machine between all runs. They are for a user who asks for a smaller run.
- `--no-cache` runs everything fresh and saves no pass, so the run after it runs it all again.
- `--exact <commit>` checks only while HEAD is that full commit ID and nothing is uncommitted. A script that lands what the run passed uses it.

### Files that change during a run

**A run of several kinds is strict.** All of its parts must read the same files. When a file that a part read changes before the end, or an edit selects a check that the run did not take, the run exits 3 with FG9013, and names the file, the part and the time. Stop the edits and run it again: what still holds is reused. A file that no part reads may change. What to do when a test writes the file: `04_reuse.md` § Files that a run writes. A file edited and restored during a test can escape this, so keep the checkout still.

**A run of tests alone is not**, such as `fastgate run api.unit`. Only a check whose own settings, Rust packages or selection changed stops with FG9013; the other checks finish, and the run exits 3 naming what to rerun. An edit that also selects new checks warns once with their names and lets the run finish.

While a `tsc` check waits for its turn, a change to an ignored file that `tsc` does not read, such as a test's JSON log, does not stop it. While `tsc` runs, that holds only in Cargo's build folder: a write to any other ignored folder ends the check with FG9013, which names the file. An ignored file that `tsc` reads always counts.

**One full run for one checkout.** While another run uses the checkout, a run of several kinds says so and waits for it to end. Then it reads the files as they are and reuses what the other one passed. Ctrl-C ends the wait. To go on at once, use another worktree: `fastgate run --worktree slot-3`. Runs of one kind, such as the tests alone, share a checkout.

Before asking for a share of the machine, a run of several kinds looks up the saved passes of custom commands together. For example, a formatter and a layout check share one file list and one fresh list to confirm it. If a command must run, the worker confirms the other command passes together after admission. A tool or command that runs invalidates that confirmation for later kinds. The worker then looks again at the files, including ignored inputs.

### Names and filters

- Put all groups and all texts into one run and not into one run each, because each run pays its own start, build check and wait, and fastgate can only fill the cores with what it knows about. Every text holds for every named group: a group without a matching test runs nothing and warns. Repeat the flag. A comma list does not work for `--filter`, because a comma can be part of a test's name.
- `--filter` and `--case` choose tests, so the run takes tests alone. Next to them a boundary's name means its tests, and a lint or type check is a usage error.
- A path matches whole path components inside the group. Use `pack/` for a single folder, `pack` for a name and `./src/pack/a.test.ts` to start at the project root. A matching folder takes every test that the tool itself finds there — linked files and folders, unusual filenames, doctests and collection hooks too — while leaving files outside it unloaded; with Bun a linked folder ends the run with exit 3, because Bun reports its tests under another path. Adding a name filter can make the tool search the whole group. Other language runners keep their usual name filters.
- On a name miss, check the suggested command for matching test paths. A text that fits no test stops the run with FG6030 and exit 2, after the tests of the other texts ran. A check that runs as one command takes a filter only when it fits the check's name, such as `api.smoke`. When no chosen check can take it, the run stops before it waits or makes anything.
- `9 cases, 6 overlap` says that an earlier group of the run had already judged six of the nine. `fastgate check` names two groups that run the same tests (FG4023). Keep them apart with `only` and `except`.
- With `--no-fail-fast`, a group that selects no cases fails with FG6013 and the other groups finish. A build failure can still stop the run.

### Output and exit codes

- Choose the output with one flag. `--agent` prints a short summary and is the default through a pipe. `--json` prints one document, in one shape for every run. `--events` streams JSON Lines. `--headless` prints nothing.
- Every run writes a log, and `--agent` and `--json` name it. `--max-output <lines>` sets the most lines of failures shown, 30 by default; the log holds the rest.
- `6 tests ran, 7 reused` counts only tests. Reused cases can come from a whole group, a part, a saved Go result or a per-program pass. Skipped tests stay separate.
- A run prints one line each minute with what runs now. One that stored passes answer prints only its result.
- The estimate on `fastgate run web.unit --agent` uses the median of each check's latest five complete passes or failures. A filter has its own history. Queue and setup time can make the total longer. The historical figures in `fastgate plan` cover more runs.
- A run that took over 5 seconds says what set its end: `types 3.0s, then the build of api and web 16s, then api.live 9.0s set the end of the run`. When a run is too slow, look at these first.
- On Linux, `--write-cap <bytes>` stops a run of tests once it wrote more than that to the disk. A run that takes another kind refuses it.
- A pass over `case-limit` warns with FG6011 and can be reused. Exit 1 means that a check failed, a test crashed or timed out, or that a build failed. A timeout on an overloaded machine gives exit 3. Exit 3 means that something has no result, such as a test whose process the kernel ended for memory. When the tests of a Rust group do not build, its doctests do not run either, and the log says so.

## `fastgate merge`

`fastgate merge <branch>` lands a branch on the receiving branch: `--into <branch>`, else `merge.into` in `fastgate.yaml`, else `origin/HEAD`. A worktree must have the branch checked out. `--dry-run` says whether it merges cleanly, and changes nothing.

1. It makes the merged tree without touching a checkout. A conflict stops it here (FG3020). Merge the receiving branch into yours, settle the conflict, and run it again.
2. It waits for any run in the branch's checkout, and moves the branch to the merge commit there.
3. It runs `merge.version` there, with `{base}` as the receiving branch's commit and the words after `--` added, and commits what the command changed. The command must not stage or commit anything itself. Keep the checkout still during a merge, because an edit that someone makes meanwhile is committed too.
4. It runs `fastgate run --exact <commit>` there. A red run stops it (FG3026), and so does one that could not run in full (FG3028). The branch keeps the merge: fix it, commit, and run the merge again, which reuses every pass.
5. It moves the receiving branch, only when it still is where the merge found it (FG3023 when another commit landed first). That is the landing, and it is never undone. The checkout that holds the receiving branch follows, and `merge.after` runs there with `{commit}`. What `after` prints ends the merge's output, so it can name the next step.

- One merge at a time lands on a repository. A second one waits, then merges onto what the first landed. Ctrl-C ends a wait for the merge lease or either checkout lock at once with exit 130. The receiving branch stays put.
- It refuses a checkout with uncommitted or untracked files (FG3021), so send its `--json` output to a place outside. It needs Git 2.38 (FG3024), and it refuses to run inside a Git hook that sets `GIT_INDEX_FILE` (FG3006), and a repository with replaced commits (FG3031).
- When the branch landed but the files of its checkout could not follow (FG3029), commit nothing there until they are right. The message names the command.
- When Git gives no answer, the merge can't tell whether it moved the branch (FG3030). Read the branch's reflog before you run it again.
- The merge refuses a commit that does not track its own config. What stands in `.fastgate/local/` still counts, and the report names it (FG2058).
- On Windows only `--dry-run` works (FG3032).
- fastgate itself never pushes. An `after` command that pushes does.

## Services

- `fastgate resources status` lists the services that fastgate started and still keeps, with their memory and who uses them. It asks no service whether it works.
- `fastgate resources gc` ends those that no run uses, of every project in this home. It needs no thread and waits for no place in the queue. When a command fails, the service stays listed; put right what the message names and run it again.
- Each home keeps its own. A trial with its own `FASTGATE_HOME` leaves its services there, so run `FASTGATE_HOME=<that home> fastgate resources gc` before you delete the folder. Once it is gone, no command can end them.

## Reading results afterwards

When a recipe made a check run again, `fastgate why api.unit` shows the modified output paths recorded for that check. It gives counts for additions, removals and modified paths it cannot show. A run without a recorded comparison has no list of names.

| Command | Shows |
|---|---|
| `fastgate last` | the latest run in this worktree, its failures and its log path |
| `fastgate last --failed` | the latest failed one |
| `fastgate status` | each check's last result in this worktree |
| `fastgate cache clear-ram` | free idle RAM cache entries across checkouts immediately. Use `fastgate doctor` first to see what is held. `fastgate cache clear-ram --json` reports `freed_bytes`. Running builds, compiler readers, test services and saved passes are left alone. |
| `fastgate why <check>` | why a check was selected, and why it was reused or ran. `--delta <ref>` asks about a change set, and `--run <id>` about an earlier run, by its run ID (below the table). For example, `fastgate why api.lint --delta HEAD` names the changed file that selects the lint. For a lint, format or type check it also gives the last decision about its pass, in `cache` with `--json`. The text of a green `fastgate run` has the same reason, one line for all checks that share it: `web.lint ran: …` |
| `fastgate analyze run <ID>` | everything about one kept run: where its time went, behind which runs it waited, what set its end, its failures and since when, and what came next (`19_analyze.md`) |
| `fastgate analyze` | the kept runs added up: core time, time to the verdict, threads used, the checks and runs that took the most, and at most five findings, the most hours first (`19_analyze.md`) |
| `fastgate analyze compare` | whether something got faster: two periods, two versions of fastgate or two runs, like against like (`19_analyze.md` § Did it get faster) |
| `fastgate analyze trend <check>` | when a check got slower or faster, with times by day and by version |
| `fastgate analyze reuse` | how often an earlier pass answered for a group of tests or another check, and why the others ran (`19_analyze.md` § Why checks ran again) |
| `fastgate analyze time` | where the time went by day, or with `--by` by project, check, command, worktree, starter, session or hour (`19_analyze.md` § The time by one thing) |
| `fastgate analyze machine` | what the runs waited for, how many were at work at once, and how much of their memory their checks held |
| `fastgate analyze failures` | what went red, each cause once, and the checks that were red and green in one state |
| `fastgate analyze code` | large files that change often, growth of code and tests, and pairs of files in different packages that change together over 30 days by default. Without a fastgate config it reads the whole Git checkout and leaves edit waits unknown (`19_analyze.md` § Where code is hard to change) |
| `fastgate times` | the slowest cases and how their time changed |
| `fastgate improve` | the open warnings of the project first, then what else to change, worked out from its newest runs and followed over time: each entry's ID, its status and what it costs. `--all` also lists what is ignored, and what the newest runs no longer show (`19_analyze.md` § Ignore a warning) |
| `fastgate improve set <ID> <status>` | saves where one entry stands: `not-started`, `in-progress`, `fixed` or `ignored`. `ignored` needs `--reason`, and the user's yes. A code such as `FG2046` in place of the ID means every warning with that code |

- Every kept run has a run ID, such as `4f2a9c01d7be`. A person copies it in the live view and gives it to you: `fastgate analyze run 4f2a9c01d7be` tells about the run, and `fastgate why <check> --run 4f2a9c01d7be` about one check in it. The first 6 characters are enough when only one run fits (FG1033). `why --run` takes only a run of this project.
- Set a suggestion `in-progress` when you start on it, and `fixed` once your change is in, so the next agent sees where it stands. fastgate calls one fixed by itself after 10 runs in a row ended without it. `not-addressed` means that a later run still shows one that a person called fixed. `gone` means that the installed version no longer finds what an older one said, so do nothing.
- `fastgate last` exits 0 also when the run that it shows had failed, so read its verdict line. It exits 3 when a newer run still runs or was killed.
- Bare `fastgate`, or `fastgate tui`, opens the live view. Never open it yourself, because it waits for keys. Read `fastgate status --machine --json` instead. Without a terminal, bare `fastgate` prints the help and exits 2 (FG1006), and `fastgate tui` exits 3 (FG1015). `FASTGATE_NO_TUI=1` keeps bare `fastgate` out of it.
- What a person finds there: Now, the runs and the line as they happen; Recent, the newest runs of every project; and Runs, Errors, Speed, Disk, Activity, Analytics, Improve and Vulnerable, which each start with a list of the projects. Runs of a project also shows what runs and waits there now, in its own box over the runs that ended. The view's numbers are those of the last 7 days, and on Vulnerable what the lists say now. Enter opens a project, and Esc goes back to the list. So name the page and the project when you point a person there, such as "Errors, then shop". Disk says how much was written, how much went to the SSD and to the RAM cache, and how much caching saved: for each project, and for each day once a project is open. Analytics and Improve say the same as `fastgate analyze` and `improve`. In a project, `Full runs` leaves out the runs with `--filter` or `--case` and says how many, and `n` counts all runs. `v` draws which script of a run led to which check. `c` copies a command and `i` the run ID. `R` restarts it into a newly installed version, and `fastgate tui --last-page` opens it where it was left. `fastgate tui theme` lists and saves its colours.
- On Code quality, open one project with Enter. Hard places ranks the ten large files that change most often. Press Enter on a file for its growth by week and the files that change with it. Press `v` for Together, `t` for another period and `c` for the matching command, such as `fastgate analyze code --since 30d --json`. The page needs a Git checkout. An export has no files to read.

## `fastgate projects`

`fastgate projects` lists what fastgate keeps of every project on this machine: its kept runs, its last run, the bytes of its logs, passes, builds and run graph in fastgate's home, what the next clean-up takes of that, and a mark. `active` has a run or a kept service that is alive, `temporary` has every checkout in the system's folders for temporary files, such as `/tmp` and `/var/tmp`, whatever `TMPDIR` says, and `gone` has no folder any more.

Use `fastgate projects remove` after you made a project to try something, and when the user asks to clean up:

```text
$ fastgate projects remove trial
Would remove 1 project, 3 runs, 152.0 KiB in fastgate's home (41 rows of the history):
project             runs  last run      logs    passes   builds     graph  mark       folder of the last run
trial-4f2a9c01d7be     3  1h ago    96.0 KiB  20.0 KiB  8.0 KiB  28.0 KiB  temporary  /tmp/trial
Nothing was removed. --apply removes them, and that can not be undone. The sums of a day by who started the runs name no project, so they stay as they are.
$ fastgate projects remove trial --apply
Removed 1 project, 3 runs, 152.0 KiB in fastgate's home (41 rows of the history):
```

- Name one or more projects, or choose them with `--temporary`, `--gone` and `--unused 30d`. Several filters choose the projects that fit all of them.
- Without `--apply` it only shows what would go. A removal can not be undone, so remove without asking only a project that you made yourself in this session. For any other, show the user the preview and ask.
- It removes the runs, times, failures, suggestions, logs, passes, builds and run graphs in fastgate's home. It never touches the project's own folder, and a removed project that runs again starts as a new one.
- `gone` also fits a project on a disk that is not mounted. Check the folder's path before you apply `--gone`.
- An active project is refused by name (FG1035). With a filter it stays, and the others go.
- A temporary project goes by itself seven days after its last run, so leave the ones that are not yours.
- Once the cache moves, the old passes are already out of use. After an interruption, repeat the same `fastgate projects remove` command with `--apply` to finish the removal. Removing a different project clears only what the interrupted command had already moved aside.
- To try fastgate itself, give it a home of its own: `FASTGATE_HOME=$(mktemp -d) fastgate run`. Then the trial leaves nothing in the user's history.

A person can do the same in the live view, so point them there when they want to look through the list and choose:

- Every page leaves temporary projects out of its rows and sums, and the edge of the list of projects says how many: `P shows 12 temporary ones`. `P` or a click there shows them. A temporary project with an active run is always shown. So a sum there can be lower than one you read: `fastgate projects` and `fastgate status --machine` count every project, and `temporary` in the `--json` of the second names the ones that the view hides.
- The Global page, under Settings in the menu, has a box Projects. Space or a click on `[ ]` chooses one, `a` chooses every temporary one, and `X` shows what would go. Cancel is picked first, and only a yes there removes them. An active project cannot be chosen, and its row says why.

## `fastgate drift`

`fastgate drift --base main` looks at the branch's diff for two signs that an agent drifted: a change that weakens a test, such as a new skip or a looser numeric bound (FG1017), and five or more fix or revert commits in a day that keep growing one folder (FG1018). It exits 1 when it finds either, 0 when it finds none and 3 when Git cannot be read. A Rust iterator call such as `items.skip(1)` is allowed. Adding `#[ignore]` still counts. Bare `fastgate drift` compares with `HEAD`, so it sees only uncommitted edits.

It checks the whole project from any folder in it, so a finding can lie outside the folder you are in. Earlier versions looked only at the current folder and below it. A script that runs `drift` in a subfolder can now exit 1 for a finding elsewhere in the project.

Run it before you hand over a branch, beside `fastgate run --delta main`. A finding is a question to answer in your reply, not a failure to hide: say why the test changed, or undo the change.

## `fastgate inspect`

In a configured project, `fastgate inspect` checks every [project rule](02_config.md#project-rules)
against the current tracked and untracked files Git lists. It only checks the
conventions in `.fastgate/rules/*.yaml`. Use a compiler or linter for code checks.

```sh
fastgate inspect --rules apps/ember/crates/tally/Cargo.toml
fastgate inspect
fastgate inspect --json
```

Use `--rules` to look up rules and exceptions for a project-relative path,
even one you plan to create. It explains the rules without running them.
Both forms accept `--json`.

Read the counts in the text report or the JSON `counts` array. For example,
`limits-in-each-crate: 18 places, 4 broken` means the rule checked 18 places
and found four violations. With rules present, a full run prints one summary,
such as `rules: 3 rules, 41 places, 1 broken`.

When the `file` pattern ends in a literal name, check the folders the rule
missed. For example, `apps/*/Cargo.toml` misses `apps/ember/crates/tally`.
The report names up to three folders and counts any others. This is
information only. Paths skipped by an exception count separately from
missed paths. Use `apps/**/Cargo.toml` to cover nested crates.

| Exit | Meaning |
|---|---|
| 0 | The checks passed or gave hints only. With no rules, the text report points to `.fastgate/rules/<name>.yaml`. |
| 1 | A rule with `level: fail` was broken, or a rule matched no places at all, even at `hint`. |
| 2 | Check the command arguments or the rule file. |
| 3 | Required data was unreadable or a gap prevented a decision about a required path, and no rule had already failed. |

A link to a regular file inside the project counts as a file name.
`fastgate inspect` never reads data through a link. It reports relevant folder links and
submodules without looking inside them. These notices are informational
unless a required path could be hidden there. A completed check with zero
places still fails.

## `fastgate vulnerabilities`

`fastgate vulnerabilities`, short `fastgate vulns`, checks the exact versions in the project's lockfiles against the lists of known vulnerabilities on this machine: Cargo, npm, Bun, pnpm, yarn, uv, Poetry, pinned `requirements*.txt`, `go.mod` and NuGet. It checks the steps that GitHub workflows and actions take from others too. It never asks the network, and no name leaves the machine. It exits 0 when everything was checked, 1 when a finding is as bad as the project's `fail-on`, and 3 when something is unknown (FG5021).

```sh
fastgate vulnerabilities                    # what to do first, then the findings by package and what is unknown
fastgate vulnerabilities --all              # the same steps, then every record, including notices and accepted ones
fastgate vulnerabilities refresh            # reads the lists again now, and waits; the one part that uses the network
fastgate vulnerabilities refresh --clear    # removes the lists from this machine
fastgate vulnerabilities show CVE-2021-44906   # what the lists here say of one advisory
```

- The report starts with the most urgent steps (`vulnerabilities.steps` in `--json`). Each step says how many open findings it covers.
- For `update`, run the command yourself in the lockfile's folder, for example `cargo update web@1.2.0` in the folder with `Cargo.lock`. fastgate never runs it. If there is no command, use the versions after the arrows. `bun update` also raises the range in `package.json` for a package that the project names itself. Run the project's tests, then `fastgate vulnerabilities` again, because another package's version range can hold back an update.
- For `raise`, move the named dependency to a release that allows the version shown. If the lockfile gives no parent, find which dependency asks for the affected package.
- For `wait`, no version without the finding is known. Replace the package or record why the project accepts the finding and when that acceptance ends.
- For `remove`, remove the harmful package and treat every key on the machine as exposed.
- Every `fastgate run` does the same check and ends with one line when there is something to say. It counts how many findings an update ends. `02_config.md` § Known vulnerabilities says how a project makes a run red for it.
- The lists refresh by themselves once a day, in a process of their own that starts after a run's answer, so nothing waits for it. CI never does this, so run `refresh` in a step there. Run it by hand on a new machine when you want an answer at once.
- **Steps in CI files.** A step gets its version from its `uses:` line: `owner/name@v4.1.2`, or the version that the comment begins with in `@<commit> # v4.1.2`, which nobody checks against the commit. GitHub's lockfile, `.github/workflows/actions.lock`, adds the steps that a step takes in itself. To end a finding, write the version shown into that line, spelled like the action's own tags. With an `actions.lock`, run `gh actions-lock` after that, because nobody edits that file by hand.
- **A loose version**, such as `@v4` or `@main`, stands for many. When the list says the same for all of them, that is the answer, and the text says "every 4.x". When only some are affected, the step is "not known": the line names it and it never turns a run red, because only a whole version in the file can settle it. Propose `@<commit> # v4.1.2`.
- **"Not checked"** also counts what the project takes from outside in forms that no list was held against, such as "11 images" and "2 copied libraries". It never turns a run red. Repeat it when you report on the project, and never write "no vulnerabilities" without it. `13_static-checks.md` § Known vulnerabilities says what looks at them.
- "Not known" is not "safe". Each line names what settles it. Never report a project as free of vulnerabilities while a line is left there.
- `13_static-checks.md` § Known vulnerabilities says what the check does not see.

## `fastgate secrets`

Run `fastgate secrets` before pushing a change that might contain a key. By default, the check finds keys with a shape of their own, not passwords. `fastgate secrets --all` also lists less certain findings, including some passwords. A match that seems to hold no whole key, such as a placeholder or a certificate, doesn't count as a leak, but every answer names its place.

It works without a project file and when the project leaves the check off. It uses Betterleaks 2.0.2 or newer locally. It never sends the change or a key elsewhere, tests a key, or prints the key. If the tool is missing, the check says so and exits 3. With the user's approval, install it with `mise use betterleaks@2`, `brew install --cask betterleaks/tap/betterleaks` or `pip install betterleaks-cli`.

```sh
fastgate secrets                     # check the change against the landing branch
fastgate secrets --base main --all   # also list binary files and less certain findings
fastgate secrets --base main --json  # read the verdict and findings under secrets
```

The check reads added lines in the working tree since the common commit, untracked files Git would add, and the branch's own commits and messages. A key taken out in a later commit can still be in history. Without `--base`, fastgate uses `merge.into` or the branch named by `origin/HEAD`, preferring the remote branch when available. Without either it checks only uncommitted changes, reports the missing history as unknown and tells you to choose a base.

The command lists files Betterleaks could not read even under a plain name in `secrets.left_out`, with or without `--all`. Check those files separately. They do not change the verdict. If fastgate cannot account for the missing bytes, it reports an incomplete check.

If Git would commit a private file such as `.env`, fastgate names the path under `secrets.closed` without opening it. The check is incomplete. Follow the advice in `secrets.unknown.way_out` and run the check again.

Read the path, line, rule and confidence. In JSON, `place.in` is `files`, `commit` or `message`. For a message the path is empty and the line counts from the start of the message. Act on where the key went.

- **Not committed.** Remove it from the file. Read it from the environment or a secret store.
- **Committed locally.** Correct the commit or its message too. Removing the line in a later commit leaves the key in Git's history.
- **Pushed.** Replace the key and revoke the old one. Others may have it.

The command exits 1 for a finding under `level: fail`, 2 for bad arguments or settings, and 3 for an incomplete check at any level. A finding that fails the check takes precedence. Read `secrets.unknown` even then. An exit of 0 can still include findings.

`secrets.binary_count` and `secrets.less_sure_count` give the counts even without `--all`. `secrets.less_sure` then holds only the matches without a whole key, which the text lists as `No whole key: <path>:<line>`. Look at one of these if a real key could stand there. A finding about a path alone has no line or fingerprint. The text ends with one settings block for the findings with fingerprints. Keep only confirmed false alarms and fill in each reason before using the block. See `02_config.md` § Leaked keys and `13_static-checks.md` § Leaked keys.

## Updating fastgate

`fastgate update` installs the newest release in the place of the installed one. `--check` only says what there is, and a version, as in `fastgate update <version>`, installs that one. On Windows it installs nothing yet and names the file to download. Run it only when the user asks. `01_install.md` § Update an installed fastgate has the rest.

## Removing fastgate

`fastgate uninstall` removes fastgate from the account after the user's yes, and leaves each project's own files. `01_install.md` § Uninstall has its flags and exit codes.
