# The commands that check a change

Project commands read `fastgate.toml` from the current folder upward. `--config <path>` reads another file beside a required `fastgate.toml`, and `--json` prints one document on stdout. `fastgate <command> --help` lists every flag and exit code. `fastgate help <command> --json` prints the same for a script, and `fastgate help --json` prints every command, flag, default, example, exit code and variable of the installed version. Look a flag up there before you use one this skill does not name, because the program describes its own version.

Variables set in the shell change every command without a flag: `FASTGATE_CONFIG` names another config file, `FASTGATE_TIER` and `FASTGATE_BUDGET` set the tier and the time budget, and `FASTGATE_CONFIG_DIR` reads machine settings from another folder. Check for them with `env | grep FASTGATE_` when a command does not behave as this skill says.

Use `fastgate config schema --resource` to print the JSON schema for one YAML resource file. Associate it with `.fastgate/resources/**/*.yaml` in your editor. Choose only one schema flag. Check inherited lists with `fastgate config show --effective` or `fastgate config explain api resources`. These inspect configuration without starting a service.

## Inspect external resources

Use `fastgate resources status --json` to list this home’s registrations. This reads the queue. It never runs a probe. A registration says who holds the reservation. Use the recipe’s readiness check to establish that a service works.

The homes of one account share one queue, and each keeps the services of its own runs. `resources status` and `resources gc` name what another home left, under `elsewhere` in `--json`, with its project, its memory and its home. End it from any folder with `FASTGATE_HOME=<that home> fastgate resources gc`. A run with its own `FASTGATE_HOME`, such as a trial, leaves its services this way, so run `gc` with that home before you delete it. Once the home is gone, no command can end the service, and you stop it yourself.

`fastgate resources gc` tries recorded stop commands for abandoned registrations and releases prepared services that no run uses. It covers every project and checkout that uses this home, so another project's next run prepares its service again. Each release takes one free thread and does not wait for it: with none free it exits 3, so run it again later. Live workers keep their resources. Fastgate verifies the original directory, commands, tools and inputs first. If a step fails or verification fails, the resource stays charged. Restore the exact files and endpoint, check ownership and retry. Fastgate permits one automatic retry after the original worker has retired, at shutdown or after a later run gains admission. If it fails, the reservation remains visible. Use explicit recovery if an old reservation leaves too little room to admit the next run. Run `fastgate resources gc --json` for each result. Broker databases still use `fastgate db gc`.

## Run in another folder or worktree

These two options work on every command. The result is the one after `cd`: the same config, and passes are reused both ways.

- `--dir <folder>`, short `-C`, acts as if fastgate had been started in that folder. A folder that is not there exits 2 (FG1001).
- `--worktree <name>` takes the worktree that has the branch `<name>` checked out, or whose folder has that name. It looks in this repository, or in the one `--dir` names. A name that fits no worktree (FG3010) or two (FG3009) exits 2 and lists them.
- A relative path in another option, such as `--config` or `--log`, counts from the new folder, as with `git -C`.
- Every command fastgate prints, such as `rerun:` and `next:`, carries `--dir` with the full path, so it works from where you stand.
- The verdict line names the checkout, such as `in slot-3 (my-branch)`. `checkout` in `--json` holds the same, also for `lint` and `typecheck`.

## Which changes each command sees

The commands do not share one default:

| Command | With no selection flag | Branch work since `main` |
|---|---|---|
| `fastgate plan` | the full run: every default target | `--changed main` |
| `fastgate run` | the full run: every default target | `--changed main` |
| `fastgate gate` | the uncommitted changes | `--delta main` |
| `fastgate lint`, `fastgate typecheck` | the uncommitted changes | `--changed main` |

- `--changed <ref>` and `--delta <ref>` mean the changes since the merge base of `<ref>` and `HEAD`, committed or not.
- On `gate`, `--changed` is a switch that takes no ref and is the default: the uncommitted changes. `fastgate gate --changed main` is a usage error (FG1001, exit 2). Name branch work on `gate` with `--delta main`. `run` takes both `--changed <ref>` and `--delta <ref>`.
- When nothing changed, `run --changed` exits 3 (FG6026), because it checked nothing. `gate` passes and says that nothing changed, and `lint` and `typecheck` exit 0. A ref that does not exist makes `gate --delta` exit 3 and the other commands exit 2.
- `fastgate gate --all` checks every default and affected target.
- A new untracked file counts as changed, so you need no `git add` for it.
- The file that this command's own output goes to is no change, as in `fastgate run --changed HEAD > out.txt`. That holds only when Git does not track it and it is empty when the run starts. Put the file of `| tee out.txt` outside the project or in `.gitignore`, because fastgate cannot tell who writes it.

## `fastgate plan`

Shows the targets a run would check, and why, and runs nothing. Each target has its reasons (the changed path, its boundaries or rule and the dependency steps), its tier and its last time.

- `--rung lint`, `--rung format`, `--rung typecheck` or `--rung check` plans the units on that rung instead of the test targets.
- `--explain <path>` shows what one path selects.
- Exit 0 means only that the plan was made. The `run_exit` field of `--json` is 3 when nothing changed, 0 when paths changed but none selects a test, and null when targets would run.

## `fastgate run`

Runs targets and judges each case against its time limit. A case with no result is never a pass. `fastgate run core cli` runs the named targets, opt-in ones too. `fastgate run --help` lists the other flags, and `04_reuse.md` says what `--no-cache` turns off.

| To | Use |
|---|---|
| run two named targets, including opt-in targets | `fastgate run core cli` |
| run every test in a boundary plus a separate target | `fastgate run frontend api` |
| limit the changed run to one boundary | `fastgate run frontend --changed main` |
| run every test target in every boundary, including affected and opt-in suites | `fastgate run --all` or `fastgate --all` |
| run what a change reaches | `--changed main` |
| run the cases whose name holds a text | `--filter <text>`. When nothing that the target reads changed since they passed, the answer is the earlier pass and nothing runs |
| run the cases of several texts in one run | `--filter <a> --filter <b>` |
| run one case by its whole ID | `--case <id>` |
| run everything, also after a failure | `--no-fail-fast` |
| run unchanged targets and cases too, such as to look for a flaky test | `--no-cache` (`04_reuse.md` says what is reused) |
| see Go's build-cache settings | `--why` |

- A boundary name and `--all` leave out a target that another one in the run covers: a part of a `parts` target, and a target whose `covered-by` names one that runs. A target typed by its name runs, unless it is a part of one that runs. `--case` also looks in the parts themselves.
- `9 cases, 6 overlap` says that six of the nine had already been judged by an earlier target of the same run. `fastgate check` names two targets that run the same tests (FG4023).
- A boundary name expands to its direct test targets. A shared boundary with no test target cannot run by name. Use `--changed` to follow a change through its users.
- A filter that matches nothing exits 2.
- `--filter` repeats: `fastgate run cli-tests --filter fmt --filter runners::go::` runs the cases whose name holds either text, in one run, and each case keeps its own time. Batch the texts you are checking into one run rather than one run per text, because each run pays its own start, build check and queue wait. Repeat the flag, never a comma list, because a comma can be part of a test's name, such as pytest's `test_add[1,2]`.
- A text that takes no case of any target in the run stops it with FG6030 and exit 2, naming that text, after the other texts' cases ran. A text another target of the run takes is not an error. `--case` still takes one whole ID.
- After a failure fastgate starts no new work, apart from the other cases in the failing case's module.
- Choose the output with one flag. `--agent` prints a short summary and is the default through a pipe. `--json` prints one document. `--events` streams JSON Lines. `--headless` prints nothing and leaves the verdict to the exit code.
- Every run writes a log, and `--agent` and `--json` name it. `--log <path>` picks the file, which must lie below `logs/` in fastgate's home.
- From 0.8.1, a run and a gate say what set their end, once that took 5 seconds: `gen-types 3.0s, then the build of api and web 16s, then api-tests 9.0s set the end of the run`. When a run is too slow, look at these first. A target that took its turn in one build folder stands after the one that built there before.
- `--max-output <lines>` sets the most lines of failures shown, 30 by default; the log holds the rest. On Linux, `--write-cap <bytes>` stops the run once its measured disk writes pass that amount.

Exit 1 means that a case failed, crashed or ran over its limit, or that a build failed. A case whose process something else killed, such as the kernel when memory is short, has no result. Exit 3 means that something has no result, or that `--changed` found no change (FG6026). When a Rust target's tests do not build, its doctests do not run either, also with `--no-fail-fast`, and the target's log and the `notes` of the error in `--json` say so.

## `fastgate gate`

Runs four rungs in order, under one share of the machine:

| Rung | What it runs |
|---|---|
| lint | the selected native lint and format units (`ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`), and the selected command units with `rung = "lint"` or `"format"` |
| typecheck | the selected native typecheck units (`mypy`, `ty`, `tsc`, `bun-check`, `clippy`), over their full scope, and the selected command units with `rung = "typecheck"` |
| test | the selected test targets, as `fastgate run` would |
| check | the full `fastgate check`, then the selected command units with `rung = "check"`, on the tree as the tests left it, compared with the commit the gate began from |

From 0.8.0, a gate shows its progress as a run does: a line when it starts, one each minute with what runs now, one for a test that hangs, and one that says why when it begins again, such as after a stop at its memory limit. A gate that stored passes answer prints only its result.

A command unit is a `runner = "command"` target with a `rung` (`02_config.md` § Lint, format and typecheck units, and `12_worked-examples.md` § Command units on the gate's rungs). It reuses its pass when nothing it reads changed, as a test target does, and its rung's row in `--json` lists it under `details.commands`. A `tsc`, `mypy`, `ty` or Clippy unit reuses its pass, and so does a rustfmt, `ruff`, `oxlint` or `oxfmt` unit that checks its full scope (`04_reuse.md` § Lint, format and typecheck units).

| A rung ends as | Meaning | The gate |
|---|---|---|
| `passed` | everything selected passed | goes on |
| `no-work` | the changes reached nothing in this rung, or `[gate] without` leaves it out | goes on |
| `failed` | a check failed | stops with exit 1 |
| `could-not-run` | a check has no result | runs the later rungs, then exits 3 |
| `interrupted` | you stopped it | stops with exit 130 |
| `not-run` | an earlier rung stopped the gate | |

- Read the verdict line. When the config has no unit for lint or typecheck, that rung is `could-not-run` and the gate exits 3 (FG9014), because a rung that checked nothing must not read as green. A project with no such unit on purpose writes `without = ["lint"]` or `["typecheck"]` under `[gate]`: the rung is then `no-work`, and the verdict line names it as left out. `rungs_without_unit` in `--json` lists both kinds.
- When the config has units for a rung but none can be selected, the rung is `could-not-run` and the gate exits 3 (FG9014).
- A typecheck rung with no unit of its own runs when a default Clippy unit is on the lint rung: it takes that unit's pass for the Rust files and still needs a unit for every other kind below.
- Every changed source file that a boundary owns, or that a target reads, needs a native unit that checks it and passes, on each of the lint and typecheck rungs the gate runs. These are the kinds it covers:
  - on both rungs: `.rs`, `.py`, `.pyi`, `.pyw`, `.ts`, `.tsx`, `.mts` and `.cts`, except a declaration file such as `.d.ts` on the typecheck rung;
  - on the lint rung: `.js`, `.jsx`, `.mjs` and `.cjs`;
  - on the typecheck rung: those JavaScript files when a `tsc` unit's `tsconfig.json` checks JavaScript.

  `fastgate check` names a unit whose language no unit on the other rung checks, with the unit to add (FG9017), so run it after you add or change a unit. Other files, such as `.go`, `.c` or `.cs`, need no native unit. When a file of these kinds has none, that rung is `could-not-run` and the gate exits 3 (FG9016), because no tool looked at the file. A command unit never counts for this, so ESLint alone does not cover a `.ts` file. A passing default Clippy unit on the lint rung also covers the typecheck rung for every module it checked, so a Rust crate needs no Clippy unit on the typecheck rung (`02_config.md` § Clippy and rustfmt). The typecheck rung's `lint_credit` in `--json` names each lint unit it took and the changed files it took it for, and a `--all` gate lists the unit with no files. When a file that this unit rests on moves before the typecheck rung ends, the gate is not green (FG9013). A Rust file that no `mod` line reaches is never covered, so delete it or wire it in. A changed source that no unit checked and that `[gate.without-paths]` names for the rung needs no pass there: the rung's row says `intentionally unchecked` with each file and its glob, and `--json` lists them under `waived` (`02_config.md` § Lint, format and typecheck units).
- A gate is green only when all its parts read the same files. It looks at the checkout before it starts, before the tests and at the end. When a file that a part read changed since, it exits 3 with FG9013 and names the file, the part and the time, such as "`src/a.ts`, which `types` reads, changed while the tests ran". Stop the edits and run it again: what still holds is reused. An edit while the gate still waits in the queue does not stop it: it chooses its work again from the files and the stored passes as they are when its turn comes. A file that no part of the gate reads may change, except while a lint or type tool runs. So may a file that the target which reads it names in its own `rewrites`, or that a step of that target names in its `outputs`. Neither line helps when a built-in lint, format or typecheck tool reads the file too, because it checked the older bytes (`04_reuse.md` § Files a run writes). A gate that is red stays red, exit 1.
- `--max-threads <n>` and `--max-memory <size>`, such as `8GiB`, keep one gate smaller than what the queue would give it. Use them on a shared machine instead of changing the reserve, which needs the user's yes.
- The check rung compares the tree with the commit the gate began from. A commit made while the tests ran is still checked, and a base that is no longer an ancestor of `HEAD` is a fault.
- When the run's private database servers cannot be retired after the rungs, the rungs keep their verdicts and the cleanup error is added beside them: a gate that was green exits 3, a red one stays 1. `fastgate db gc --stop` retires the servers once nothing of the run is alive.
- The gate reuses passes as `run` does. `--no-cache` runs every target and unit fresh and saves no pass, so the gate after it runs them again. Leave it out of a gate whose passes you want to reuse.
- `--exact <commit>` gates the checkout only while HEAD is that full commit ID and nothing is uncommitted or untracked, else exits 3. A script that lands what the gate passed uses it, as `fastgate merge` does.
- `--test-target <name>` runs only that test target under the gate's lock. Repeat it for more. `--test-all` runs every default and affected test target without the other rungs.

**One gate per checkout.** A gate locks its checkout. While another gate or a `fastgate run` holds it, a gate does not wait: it exits 3 at once with FG8011, "the gate could not lock the checkout". Wait for the other one to end, or gate another worktree.

**Another worktree.** `fastgate gate --git <name>` gates one of this repository's worktrees, as if fastgate ran inside it. Name it by its path, or by the last parts of its path, such as `slot-3`. A branch or a commit is refused (FG3013), because it has no checked-out files. When a name fits two things, write `worktree:<name>` (FG3009).

## `fastgate merge`

`fastgate merge <branch>` lands a branch on the receiving branch: `--into <branch>`, else `into` under `[merge]`, else `origin/HEAD`. A worktree must have the branch checked out.

1. It finds the merged tree with `git merge-tree`, which touches no checkout. A conflict stops it here (FG3020) and changes nothing. Merge the receiving branch into yours, settle the conflict, and run it again.
2. It waits for any run in the branch's checkout, checks again that the checkout still holds the branch, clean and where the merge found it, moves the branch to the merge commit, then moves the checkout's files after it, so the gate builds where the branch's builds are warm.
3. It runs `version` under `[merge]` there, with `{base}` as the receiving branch's commit and the words after `--` added. It commits what the command changed on top of the merge commit, and stops when the command moved the branch or its checkout. The command must leave its edits unstaged: fastgate stages them itself, and refuses when the index holds a staged change, because staging would overwrite it. An unstaged edit someone else makes in that checkout while the command runs is committed with the versions, so keep the checkout still during a merge.
4. It runs `fastgate gate --all --exact <commit>` there, on the project it was started on. A red gate stops it (FG3026). So does a gate that could not run in full, or whose report does not say it checked exactly that commit in that project (FG3028). The branch keeps the merge: fix it there, commit, and run the merge again, which reuses every pass.
5. It waits for any run in a checkout that holds the receiving branch, and checks that it is clean at the receiving branch's commit. Then it moves the receiving branch in one ref update that also checks the branch still holds the gated commit, and only while the receiving branch is still where the merge found it (FG3023 when another commit landed first). That update is the landing, and it is never undone. The checkout that holds the receiving branch then moves its files after it, and `after` under `[merge]` runs there with `{commit}`. With no such checkout, `after` does not run, and the merge says so. What a successful `after` command prints on standard output ends the merge's text output, under `The after-merge command printed:`, and is `merge.after_output` in `--json`, so `after` can name the next step, such as the release pull request to open. Write that step to standard output: standard error is shown only when the command fails, as the tail of its FG3027 warning, which leaves the landing in place.

- One merge lands on a repository at a time, from any of its worktrees. A second one waits for the first, then merges onto what the first landed.
- It refuses a checkout of the branch with uncommitted or untracked files, and a checkout of the receiving branch with uncommitted changes (FG3021). An index entry marked `assume-unchanged` or `skip-worktree` counts as a change. So does an untracked or ignored file, or a link, where the merge puts a tracked path or a folder above one, and a submodule checked out where its commit changes. It needs git 2.38 or later (FG3024).
- It refuses a repository with replacement refs or a graft file (FG3031), because git then shows other commits than the branches hold. It checks again after each wait.
- Its own report counts as an untracked file: send `--json` output outside the branch's checkout, or the merge refuses before it writes. It refuses `GIT_INDEX_FILE` (FG3006), so run it outside a git hook, and a worktree whose HEAD git cannot read (FG3022), because that worktree may hold the receiving branch.
- When the receiving branch landed but its checkout's files could not follow, the merge says so (FG3029) and does not move the branch back. Commit nothing in that checkout until its files are right. The message's next command is a `git read-tree -m -u` that finishes the move only when, as the message is written, the checkout still holds the branch at the new commit, its index and tracked files are exactly the old commit, and no untracked or ignored file stands in the way. Otherwise it is `git status` there, which shows what to put right.
- The merge's gate refuses a commit that does not track its own config: the project file, each link to it, and its included files. A local file (`fastgate.local.toml`, `.fastgate/local/`) is the machine's own and still counts, but when it defines or changes a target, a boundary or `[gate]`, the gate and the merge's report warn and name each one (FG2058).
- When git gives no answer and the branch it moved then holds neither commit, or cannot be read, the merge cannot tell whether it moved it (FG3030). Read the branch's reflog before you run it again, so no version is raised twice.
- `--dry-run` says whether the branch merges cleanly, and changes nothing.
- Until the receiving branch moved, an interrupt leaves it where it was. An interrupt while the merge waits for another run takes effect when that wait ends, and the merge then moves nothing.
- Every git write and the `version` command keep the merge's locks until they end, also when fastgate dies first, so no second merge writes beside them. On Windows a lock cannot pass to them, so a merge refuses there before it reads or writes anything (FG3032); `--dry-run` works.
- `version` and `after` are the project's own commands, run as the user, with the user's git access, like any script in the repository. Write them as the project's maintainers would. fastgate itself never pushes, but an `after` command that pushes does.

## `fastgate lint` and `fastgate typecheck`

Each runs one rung of the gate on its own, with the native units only. Neither edits a file.

- `fastgate lint [unit]` runs the lint and format units over the changed files. A change to `fastgate.toml` or to a tool's config makes a unit check its whole scope. rustfmt then checks only the files that use the config. Clippy always checks the selected packages in full.
- `fastgate typecheck [unit]` runs each selected typecheck unit over its whole scope. For Rust this runs Clippy. A `tsc` unit defaults to `bun check` when compatible Bun 1.5 or newer is available. Read `checkers` in the JSON or use `fastgate why <unit>` to verify the choice. See `02_config.md` § TypeScript: bun check or tsc.

Both exit 0 when no change needed a check. When a change selects a command unit, both stop with exit 3 (FG9014) and name `fastgate gate`, which runs it, and `fastgate run <name>`, which runs it alone. So prove a change with `fastgate gate`, not with `lint` and `typecheck`.

## Reading results afterwards

| Command | Shows |
|---|---|
| `fastgate last` | the latest `run` or `gate` in this worktree, its failures and its log path |
| `fastgate last --failed` | the latest failed one |
| `fastgate status` | each target's last result in this worktree |
| `fastgate why <target>` | why a target was selected, and why it was reused or ran. `--changed <ref>` asks about a change set, and `--run <id>` about an earlier run, by its run ID (below the table). For a lint, format or typecheck unit it gives the last decision about its pass, in `cache` with `--json`. The text of a green `fastgate gate` has the same reason, one line for all targets and units that share it: `web-oxlint ran: …` |
| `fastgate analyze run <ID>` | from 0.7.1, everything about one kept run: where its time went, behind which runs it waited, what set its end, its failures and since when, and what came next (`19_analyze.md`) |
| `fastgate analyze` | from 0.7.1, the kept runs added up: core time, time to the verdict, threads used, the targets and runs that took the most, and at most five findings, the most hours first (`19_analyze.md`) |
| `fastgate analyze compare` | from 0.7.1, whether something got faster: two periods, two versions of fastgate or two runs, like against like (`19_analyze.md` § Did it get faster) |
| `fastgate analyze trend <target>` | from 0.7.1, one target per day and per version, and the days on which it changed |
| `fastgate analyze reuse` | from 0.7.1, how often an earlier pass answered for a test target or a unit of a gate, and why the others ran (`19_analyze.md` § Why targets ran again) |
| `fastgate analyze graph` | from 0.8.1, how often the project's run graph would have answered as the kept passes did, and every green of the graph that was red (`19_analyze.md` § What the run graph would have done) |
| `fastgate analyze time` | from 0.7.1, where the time went by day, or with `--by` by project, target, command, worktree, starter, session or hour (`19_analyze.md` § The time by one thing) |
| `fastgate analyze machine` | from 0.7.1, what the runs waited for, how many were at work at once, and how much of their memory their targets held |
| `fastgate analyze failures` | from 0.7.1, what went red, each cause once, and the targets that were red and green in one state |
| `fastgate times` | the slowest cases and how their time changed |
| `fastgate improve` | each suggestion the project's gates stored, followed over time: its id, status, how many refreshes saw it, from 0.7.1 the time it can win at most, the most first, the version and the run ID that first and last showed it, and what to change. From 0.8.0 one entry for each target and cause, with the findings of `fastgate analyze`; `--all` also lists what the last gate no longer found and what has no measured gain |
| `fastgate improve set <id> <status>` | saves where one suggestion stands, `not-started`, `in-progress`, `fixed` or `dropped`, in the home's store, so it survives a crash |

- From 0.7.1 every kept run has a run ID of 12 hexadecimal digits, such as `4f2a9c01d7be`. A person copies it in the live view, in the details of a run (`Run ID`, a click on it or `i`), and gives it to you: `fastgate analyze run 4f2a9c01d7be` tells about the run, and `fastgate why <target> --run 4f2a9c01d7be` about one target's reuse in it. The first 6 characters or more are enough when only one run fits; when more fit, the command lists them and exits 2 (FG1033), so ask for more of it. `analyze run` finds a run of any project; `why --run` exits 2 for another project's run and names that project. The run's internal ID (`run_id`) works too. The first line of `fastgate last` shows both, and `--json` has the ID as `short_id`.
- Set a suggestion `in-progress` when you start on it, and `fixed` once your change is in, so the next agent and the live view's Improve page see where it stands. fastgate calls one fixed by itself after 10 gate refreshes in a row miss it, but never changes a status a person set to `dropped` or `fixed`. One a person called fixed that a gate still finds reads `not-addressed`: the change did not end it. An unknown id exits 2 (FG1001).
- From 0.7.1 `fastgate improve` says which fastgate found a suggestion and in which run. Open that run with `fastgate analyze run <ID>` to see what it saw. A suggestion that an older version gave and the installed one no longer finds reads `gone`, so do nothing about it; from 0.8.0 only `--all` lists it, before it stood under `closed:`. `unknown` or `not kept` means that nobody can tell the run any more, never that there was none.
- `fastgate last` exits 0 also when the run it shows had failed, so read its verdict line.
- It exits 3 when a newer run still runs or was killed. The first line says so, and the report below it is the older one.
- Bare `fastgate`, or `fastgate tui`, opens the live view in a terminal. Never open it yourself, because it waits for keys; read `fastgate status --machine --json` instead. Without a terminal, bare `fastgate` prints the help and exits 2 (FG1006), and `fastgate tui` exits 3 (FG1015). Bare `fastgate` stays out of the view when `FASTGATE_NO_TUI=1` or `TERM=dumb` is set. The live view shows runs as they happen, a Details section for the selected run (each target with its state or time, and the threads, memory and disk writes the run used; from 0.8.0 `v` turns its time line into a graph of which script led to which check or test, what ended last and what a failure blocked), who runs what and how often, the machine, and the Settings section (`02_config.md` § Where the config lives). From 0.7.1 its side menu holds Now, Runs and Errors, then Resources (Speed, Disk, Activity, Remote CI), Analytics (Analytics, Improve, Vulnerabilities, AI slop guard, Code quality) and Settings. Activity is the page that older versions call Analytics. Remote CI, AI slop guard and Code quality are coming soon and show no numbers. From 0.8.0 Analytics shows a person what `fastgate analyze` says, and Improve what to change first (`19_analyze.md` § The same in the live view); before, Analytics was coming soon too. It takes the mouse: a click selects a page or a row, the wheel scrolls, also Details, and resting on a bar or a target says what it shows. Hold Shift to select text in it. Every page shows the selected row in one Details panel, under the list when the terminal is too narrow for both; a command in it has a `[copy]` button, and `c` copies it, as `i` copies the ID of the run from 0.7.1. The Errors page names each cause by its kind and its test, and `o` in its Details opens the cause's newest run on the Runs page. A failed run's row on the Runs page marks how much failed and where, and every page reads a failure the same way: its kind, a short gist with long values folded, and the two sides of a comparison. From 0.7.1 `fastgate tui --last-page` opens the view where it was left, also after its terminal was closed: the page, its tab, the time range, the project, the search and the open run. Without the flag, and with no place kept, it opens on Now. `fastgate tui theme` prints the view's colour theme, and `fastgate tui theme <name>` saves one in `tui.toml` in fastgate's home. When a newer fastgate is installed in its place, `R` restarts the view into it. It hides narrowed runs, those given `--filter` or `--case`, at first: their rows and their part of every page's sums. The chip after the project chip says how many it hides, and `n` or a click on it shows them. From 0.7.1 it hides the projects in temporary folders in the same way, with `P` (§ `fastgate projects`). A failure a narrowed run met stays on Errors either way, and a usual time counts full runs only either way.

## `fastgate projects`

From 0.7.1, `fastgate projects` lists what fastgate keeps of every project on this machine: its kept runs, its last run, the bytes of its logs, passes, builds and run graph in fastgate's home, what the next clean-up takes of that, and a mark. `active` has a run or a kept service that is alive, `temporary` has every checkout in the system's folders for temporary files, such as `/tmp` and `/var/tmp`, whatever `TMPDIR` says, and `gone` has no folder any more.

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
- After an interruption run the same `fastgate projects remove` with `--apply` again: it finishes the removal. One for another project deletes only what the stopped one had already taken away.
- To try fastgate itself, give it a home of its own: `FASTGATE_HOME=$(mktemp -d) fastgate run`. Then the trial leaves nothing in the user's history.

A person can do the same in the live view, so point them there when they want to look through the list and choose:

- Every page leaves temporary projects out of its rows and sums, and the chip `P 12 hidden` says how many. `P` or a click on the chip shows them. A temporary project with an active run is always shown. So a sum there can be lower than one you read: `fastgate projects` and `fastgate status --machine` count every project, and `temporary` in the `--json` of the second names the ones that the view hides.
- The Global page (`9`) has a box Projects. Space or a click on `[ ]` chooses one, `a` chooses every temporary one, and `X` shows what would go. Cancel is picked first, and only a yes there removes them. An active project cannot be chosen, and its row says why.

## `fastgate drift`

`fastgate drift --base main` looks at the branch's diff for two signs that an agent drifted: a change that weakens a test, such as a new skip or a looser numeric bound (FG1017), and five or more fix or revert commits in a day that keep growing one folder (FG1018). It exits 1 when it finds either, 0 when it finds none and 3 when Git cannot be read. Bare `fastgate drift` compares with `HEAD`, so it sees only uncommitted edits.

Run it before you hand over a branch, beside `fastgate gate --delta main`. A finding is a question to answer in your reply, not a failure to hide: say why the test changed, or undo the change.

## `fastgate vulnerabilities`

`fastgate vulnerabilities`, short `fastgate vulns`, checks the exact versions in the project's lockfiles against the lists of known vulnerabilities on this machine: Cargo, npm, Bun, pnpm, yarn, uv, Poetry, pinned `requirements*.txt`, `go.mod` and NuGet. It never asks the network, and no package name leaves the machine. It exits 0 when everything was checked, 1 when a finding is as bad as the project's `fail-on`, and 3 when something is unknown (FG5021).

```sh
fastgate vulnerabilities                    # the findings by package, what is unknown, and how old the lists are
fastgate vulnerabilities --all              # every record on its own, with notices and accepted ones
fastgate vulnerabilities refresh            # reads the lists again now, and waits; the one part that uses the network
fastgate vulnerabilities refresh --clear    # removes the lists from this machine
fastgate vulnerabilities show CVE-2021-44906   # what the lists here say of one advisory
```

- Every `fastgate run` and `fastgate gate` does the same check and ends with one line when there is something to say. `02_config.md` § Known vulnerabilities says how a project makes a gate red for it.
- The lists refresh by themselves once a day, in a process of their own that starts after a run's answer, so nothing waits for it. CI never does this, so run `refresh` in a step there. Run it by hand on a new machine when you want an answer at once.
- "Not known" is not "safe". Each line names what settles it. Never report a project as free of vulnerabilities while a line is left there.
- Raise the package to the version after the arrow to end a finding, then run the project's tests. "Brought in by" names the package to raise when the project does not name this one itself.
- `13_static-checks.md` § Known vulnerabilities says what the check does not see.

## Updating fastgate

`fastgate update` installs the newest release in the place of the installed one. `--check` only says what there is, and a version, as in `fastgate update <version>`, installs that one. On Windows it installs nothing yet and names the file to download. Run it only when the user asks. `01_install.md` § Update an installed fastgate has the rest.

## Removing fastgate

`fastgate uninstall` removes fastgate from the account after the user's yes, and leaves each project's own files. `01_install.md` § Uninstall has its flags and exit codes.
