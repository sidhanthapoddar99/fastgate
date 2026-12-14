# What the worktrees of one repository share

fastgate names a project by its repository's Git common directory, the folder `git rev-parse --git-common-dir` prints. Every worktree of one repository has the same common directory, so every worktree is the same project, with one share of the fastgate home. `[general] id` in `fastgate.toml` replaces the derived name. `fastgate status` prints the project's ID after the checkout path, so you can see that two worktrees agree.

Two separate clones have two common directories, so they are two projects and share nothing. Give both the same `[general] id` when they should share a project budget and home records.

## Shared across worktrees

| What | How |
|---|---|
| The queue share | `[share]` caps what all of the project's worktrees hold at once (`06_queue-and-status.md`). |
| Passes | A target or a typecheck unit whose files, tools, packages and variables are the same as at its last pass is answered from that pass, in whichever worktree it ran (`03_commands.md`). `path-independent = false` turns it off for a target. A pass also stays in its worktree when the build read a file outside it that is not in a system folder such as `/usr`. |
| Go builds | The go runner trims source paths by default and keeps its build cache at `cache/<project>/go` in the fastgate home, so worktrees reuse each other's compiled packages, and the saved results of tests that read no file. `trimpath = false` turns it off, and a `GOCACHE` set in the target or the environment wins. |
| Rust builds | Linked worktrees take turns on Cargo build folders in the fastgate home, so a new one compiles no outside crate again. The main checkout builds in its own `target/`. `[rust.test] share-builds` changes this (`02_config.md`, § Rust targets). |

## Not shared

CMake builds: each checkout and each set of options has a build folder of its own at `cache/<project>/cmake` in the fastgate home, so a new worktree builds a CMake project from nothing once, at its first edit. A folder goes when its checkout is gone or after 30 days without a run.

| What | Why |
|---|---|
| Results and history views | `fastgate status` and `fastgate last` show this worktree's runs only. |
| Check verdicts | Selected checks run fresh in each worktree. |
| `fastgate.local.toml` | It holds one person's settings for one checkout, and Git ignores it. |
