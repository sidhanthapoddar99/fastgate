# What the worktrees of one repository share

fastgate names a project by its repository's Git common directory, the folder `git rev-parse --git-common-dir` prints. Every worktree of one repository has the same common directory, so every worktree is the same project, with one share of the fastgate home. `[project] id` in `fastgate.toml` replaces the derived name. `fastgate status` prints the project's ID after the checkout path, so you can see that two worktrees agree.

Two separate clones have two common directories, so they are two projects and share nothing. Give both the same `[project] id` when they should share a project budget and home records.

## Shared across worktrees

| What | How |
|---|---|
| The queue share | `[share]` caps what all of the project's worktrees hold at once (`06_queue-and-status.md`). |
| Go builds | The go runner trims source paths by default and keeps its build cache at `cache/<project>/go` in the fastgate home, so worktrees reuse each other's compiled packages. `trimpath = false` turns it off, and a `GOCACHE` set in the target or the environment wins. |
| Cargo dependency builds | Before a Rust target runs, fastgate can seed the missing dependency units from an idle worktree with the same `Cargo.lock` and compiler. Cargo still checks each unit. `--why` shows the donor, and `FASTGATE_SEED_BUILDS=0` turns seeding off. |

## Not shared

| What | Why |
|---|---|
| Results and history views | `fastgate status` and `fastgate last` show this worktree's runs only. |
| Check verdicts | Selected checks run fresh in each worktree. |
| `fastgate.local.toml` | It holds one person's settings for one checkout, and Git ignores it. |
