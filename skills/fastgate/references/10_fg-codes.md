# Fix a run from its FG code

Every fastgate error and warning carries a stable code, such as `FG6021`, with its cause, its location and a next command. Fix from the code, not from a guess:

1. Read the diagnostic: `error[FG6021]: <cause>`, then `--> <file:line>` when it has a place, then `hint: run <next command>`. Under `--json` the same parts are `code`, `cause`, `location` and `next`.
2. Run `fastgate explain <code>` for what it means, why fastgate stops, and the fix.
3. When a tool ended without a result, the cause ends with the tool's own error, or with its last lines when it named none. Read the target's log for the rest. The diagnostic names the log, and `fastgate last --failed` finds the latest failed run.
4. Fix, then run the same command again.

`fastgate explain` with no code lists every code with its exit code and title.

## The families

| Codes | Area |
|---|---|
| FG1xxx | the command line, output and the terminal; FG1900 is a crash, a fastgate bug |
| FG2xxx | reading the config files |
| FG3xxx | Git: the work tree, refs, merge bases, the index |
| FG4xxx | selection rules: globs, names, owners, what the rules match |
| FG5xxx | the fastgate home and its store |
| FG6xxx | runs: targets, runners, cases, budgets, reports |
| FG7xxx | the test database broker |
| FG8xxx | the machine queue, leases and memory |
| FG9xxx | lint, format and typecheck units |

## Codes you meet while adopting fastgate

| Code | Exit | What it means | Fix |
|---|---|---|---|
| FG2001 | 2 | no `fastgate.toml` from here upward | run `fastgate init` at the project root, or pass `--config` |
| FG2010, FG2011, FG2013 | 2 | a key is unknown, has the wrong type, or has a value not allowed | the error names the file, line and column; `fastgate config explain <key>` gives the right form |
| FG2026 | 2 | Git tracks `fastgate.local.toml` | `git rm --cached fastgate.local.toml` and ignore it |
| FG3001 | 2 | the project is not in a Git work tree | run from a checkout |
| FG3003 | 2 | the ref shares no history with `HEAD` | compare with a ref that does |
| FG3009 | 2 | a `--git` name is more than one of a worktree, a branch and a commit | write `worktree:<name>`, `branch:<name>` or `commit:<id>` |
| FG3010, FG3011 | 2 | a `--git` name matches nothing, or its path is not a worktree top of this repository | `git worktree list`; run from inside that checkout instead |
| FG3012 | 3 | a shallow clone holds no merge base of the ref and `HEAD` | `git fetch --unshallow`, or `git fetch --deepen=<n>` until the merge base is fetched |
| FG3013 | 2 | a `--git` branch or commit has no checked-out files | name a worktree with the code checked out |
| FG4005 | 2 | two targets' `owns` match one path | narrow one `owns`, or write a `[[rule]]` for the path |
| FG4010 to FG4014 | 0 (warning) | a rule matches nothing or never wins, a tracked file matches no rule, an owner reaches nothing, a `reads` glob matches nothing | `02_config.md` § `fastgate check` |
| FG4020 | 3 | a full run is needed and no target is a default | mark the targets a full run needs `selection = "default"` |
| FG6003 | 2 | a heavy-tier target has no `budget` | set one; tell the user, because a budget is a decision |
| FG6011 | 1 | a case passed over its budget | `07_flaky-and-slow.md` |
| FG6013 | 1 | a target found no test cases | fix its `filter`, `packages` or `manifest` |
| FG6016 | 1 | a case passed only after a retry | `07_flaky-and-slow.md` |
| FG6021 | 3 | the runner wrote no report | fix what the tool says at the end of the cause, such as a syntax error in its config file. For Rust, first check that `Cargo.lock` is committed: without it the log shows `cannot create the lock file ... because --locked was passed` |
| FG6022 | 3 | the runner failed but its report says every case passed | something failed outside the cases, such as a crash after the report, a leaked process, or a tool that never started its tests; the cause ends with what the tool said |
| FG6024 | 3 | a runner's program could not start | install the tool the target needs, or set its version where the cause names a version manager's stand-in. For Rust, the hint names `mise install` even when the cause is a missing `Cargo.lock`, so read the log first. As a warning, FG6024 names scratch folders of other runs the sweep could not retire; it leaves the exit code alone, and the sweep retries them on the next run |
| FG6026 | 3 | `run --changed` found no change, so nothing was checked | run `fastgate run` for every default target, or name targets |
| FG6031 | 3 | the memory guard cannot start: no user systemd | on CI, follow `09_wiring.md` § In CI; on a workstation, fix user systemd and ask the user |
| FG6036 | 3 | a target was answered from its last pass, and its files changed while the others ran | run again: the pass is deleted, so the next run runs the target fresh. The cause names the first file or folder that changed. When a run writes it each time and no test reads it, add it to `[cache] exclude` |
| FG6037 | 0 | warning: a fresh run did not repeat a stored pass, so the pass was deleted | the fresh result counts. Find what decides it that fastgate does not watch (`04_cache.md` § What no key holds), or the flaky test |
| FG6038 | 0 | warning: an ignored file changed while the target ran, so its pass is not kept and the next run starts it again | when no test reads what an earlier run left there, add the name that the warning gives to `[cache] exclude` |
| FG8024 | 3 | the run was stopped for memory | `fastgate queue` and `fastgate status --machine` show the pressure; run again when memory is free |
| FG8027 | 1 | a failed job hit its own memory cap | rerun with a larger grant: `fastgate queue exec --memory <size>` |
| FG8035 | 0 | warning: the run reached its memory limit | nothing: a large build's files fill it, and the result holds. If a test can skip itself after an error, read the log |
| FG9001 | 1 | a lint, format or typecheck tool found problems | each finding names its file, line, rule and tool; run the tool's own fixer or formatter, then fix the rest |
| FG9002 | 3 | a unit's tool could not start | install it, or fix `executable` or `launcher` |
| FG9003 | 3 | the tool's version is not the unit's pinned `version` | install the pinned version, or change the pin on purpose |
| FG9004 | 3 | fastgate could not read the tool's output | the message names the part it could not read. Some real ruff and mypy runs hit this; prove the change with `fastgate run` and `fastgate check` meanwhile |
| FG9007 | 3 | a unit's paths hold no file its tool checks | fix the unit's `paths` or `root` |
| FG9008 | 2 | a unit's settings are not valid, such as a `rung` that does not match the tool | the error names the key |
| FG9009 | 2 | a unit is placed so selection could take it for a test | select it with `follows` or `reads`, never with a rule, `reaches` or `selects` |
| FG9014 | 3, or a warning in `gate` | the lint or typecheck rung has no unit to follow the changes | add a unit with `follows`; as a warning, the config has no unit for the rung and the gate went on without it |
