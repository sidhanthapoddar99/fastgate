# What the worktrees of one repository share

fastgate names a project by its repository's Git common directory, the folder `git rev-parse --git-common-dir` prints. Every worktree of one repository has the same common directory, so every worktree is the same project, with one share of the fastgate home. `[project] id` in `fastgate.toml` replaces the derived name. `fastgate status` prints the project's ID after the checkout path, so you can see that two worktrees agree.

Two separate clones have two common directories, so they are two projects and share nothing. Give both the same `[project] id` when they should share passes.

## Shared across worktrees

| What | How |
|---|---|
| Command passes, traced or with `cache-inputs = "declared"` | A pass recorded in one worktree is reused in another when the key and every input match (`04_cache.md`). The checkout's path is replaced by a placeholder before keying, so different checkout paths still match. The environment is in the key, so run both worktrees from the same environment, such as the same gate script. |
| Typecheck passes | A unit with `cache-inputs = "declared"` that passed with zero findings is reused in any worktree of the project. A hit still runs the tool's `--version` and requires the pinned version. |
| The queue share | `[share]` caps what all of the project's worktrees hold at once (`06_queue-and-status.md`). |
| Go builds | The go runner trims source paths by default and keeps its build cache at `cache/<project>/go` in the fastgate home, so worktrees reuse each other's compiled packages. `trimpath = false` turns it off, and a `GOCACHE` set in the target or the environment wins. |
| Cargo dependency builds | Before a native Rust test run, fastgate can seed the missing dependency units from an idle worktree with the same `Cargo.lock` and compiler. Cargo still checks each unit. `--why` shows the donor, and `FASTGATE_SEED_BUILDS=0` turns seeding off. |

## Not shared

| What | Why |
|---|---|
| Native Rust passes | Each checkout builds its own test binaries in its own build folder under its ignored `target/`, named from the checkout's absolute path. A Rust pass records those binaries with their content digests, so another worktree's lookup looks for binaries it does not have and misses. Each worktree earns its own Rust passes. |
| Results and history views | `fastgate status` and `fastgate last` show this worktree's runs only. |
| Lint and format | They always run fresh, in every worktree. |
| `fastgate.local.toml` | It holds one person's settings for one checkout, and Git ignores it. |

## When reuse across worktrees does not happen

Read the decision before you guess. `fastgate gate --json` gives the test rung's `details.cache`, and `fastgate run --why --verbose` prints one line per target.

| `why` says | Cause | Fix |
|---|---|---|
| `no previous pass for this command, tools and environment` | the other worktree's run had a different environment, fastgate program, target settings or tool | run both from the same script and the same fastgate; compare `env` between the two shells |
| `unkeyable` | the traced inputs could not be proved | use `cache-inputs = "declared"` when the rules name every input |
| `the JUnit report does not prove zero retries for every passing case` | the test runner's report has no retry counts | use a reporter that writes them, or drop `junit` (`07_flaky-and-slow.md`) |
| a miss on a Rust target in a fresh worktree | each checkout has its own test binaries | expected; nothing to fix |
