# fastgate — agent brief

fastgate is one Rust command-line program that selects, builds, tests, lints and caches for every major language, for coding agents working across many worktrees and projects. A project's `ctl gate` calls it. Its first user is NeuraSutra Studio. The repo holds one app, the program at `apps/fastgate/`. It is open source under MIT OR Apache-2.0 and ships as prebuilt binaries on GitHub Releases, pinned by version through mise.

This brief is a contract: audits compare the repo against the tables below, not against a general standard. Keep it matching reality. Update it in the same change that re-decides a choice, because a brief that lags the code is read as drift at the next audit.

## Start here

- The work is tracked in `docs/`, an agent-knowledge-system project. The umbrella issue is `docs/data/issues/<date>-fast-gate/`: read its `issue.md`, then `plans/01_build-fast-gate/overview.md`. Load the `agent-ks:agent-ks-issues` and `agent-ks:agent-ks-cli` skills before you edit the tracker, and run `agent-ks --config-dir docs/config check issues` after.
- `docs/` is not committed yet, at Sid's request, and `.gitignore` keeps it out until he decides otherwise. Edit it only in this main checkout, because a copy in a worktree drifts and nobody sees it.
- The testbed is Studio's worktree slot 2, `/home/sid/projects/06_04_NeuraSutra/neurasutra-studio/.worktrees/slot-2`, branch `fast-gate-testbed`. It never merges into Studio `main`. Read Studio's `AGENTS.md` and `scripts/AGENTS.md` before you work there.

## Hard limits

- No push, no public repo and no release without Sid's yes, because they publish.
- Never push or merge anything into Studio, and never touch a Studio development or production database, stored object or bucket, because they hold real data.
- In Studio, run Cargo only through `ctl`, `scripts/common/memory-scope.sh --`, or `fastgate run`, whose own guard runs each target in a user systemd scope with swap off, because an unguarded build can exhaust the machine. Never run bare Cargo there.
- Never read a `.env` file, or anything under `~/.cswap`, because they hold credentials.
- Only Sid marks an issue or a subtask `done` or `dropped`.

## Working rules

These bind every agent on every change.

- `ctl` is the only way to set up, test and gate this repo. Never call cargo directly for the gate's work, because `ctl` applies the TESTING settings, the memory lid and the receipts.
- Keep settings in the ignored root `.env`, grouped by kind with two-line hash headers. Read `.env.template` for the contract.
- Measure each stage before and after, on a warm testbed, and record the numbers in its subtask.
- Pin every tool version from a live source, never from memory.
- Keep crates small, one job each. A crate joins the workspace in the stage that first needs it. When the code cannot be sure of an answer, return an error, because a wrong answer that looks right cannot be caught later. A check that could not run never reports a pass.
- Documentation points at code, never the reverse. A code comment never names a doc page, a plan, a tracker issue or a skill file, because those move and renumber and no test reads comments; write the rule into the comment instead. `ctl check` fails code that names a skill page or a tracker issue. `README.md` and `AGENTS.md` are the entry doors and may point anywhere.
- Every git worktree lives in a slot, `.worktrees/slot-<n>` in this repo, and nowhere else, because a slot reuses its warm builds and git ignores it. Pull the default branch in the main tree first, because `ctl worktree create <branch>` starts the branch from the main tree's HEAD. Create one with `ctl worktree create <branch>`, which prints the slot's path, not `git worktree add`, because only `ctl` puts a branch on a slot with its own ports. Free it with `ctl worktree remove <branch>` once the main tree has merged the branch, so the next worktree can take the slot. A free slot has no branch checked out, so never park a placeholder branch in one. Never move or delete a slot, because its fixed path keeps its builds valid. `ctl dev`, `test` and `gate` refuse in the main checkout, because its builds are cold; `WORKTREE_ONLY=0` lifts that only for a checkout with no slots, such as CI.
- Load the `project-testing` skill before you write or fix a test, run or debug `ctl gate`, change the ladder, or offer a review pass, because the rules for those live there and this brief holds only this repo's choices. Load the `project-setup` skill for where things go and how they connect. Load the `project-release` skill before you add CI or a GitHub workflow, publish anything, or make or check a tag or a release, because what counts as a release and the registries' setup live there.
- Test only what you change: `ctl test fastgate` while you work. The gate records each tree it passed and skips that tree the next time, so never run it after every edit.
- Land finished work with `ctl merge <branch>`. It gates the clean merged tree, raises the versions, proves the version rewrite and fast-forwards the default branch. It never pushes, so push the default branch afterwards only when Sid asks. Do not run `ctl gate` before it, because the merge checks its own live inputs. Run `ctl gate` alone only for a branch you are not landing yet. A commit on a branch leaves every version as it is, because people receive a merge, not a commit.
- Keep this file to current facts: what to do, with its reason. Git holds the history, and the tracker holds plans and deferrals. `ctl check` fails a brief over 200 lines, all briefs over 32 KiB together, or a date in a brief.

## Recorded choices

| Axis | Choice |
|---|---|
| Product | one CLI; no general backend service, frontend, desktop or mobile app, data engine or operator plane. Queue scopes keep tools warm. An opt-in local watcher prepares passes while the queue is idle. |
| App shape | the `<cli>` surface: a Cargo workspace at `apps/fastgate/`, crates under `apps/fastgate/crates/`, gate target `fastgate` |
| Development sign-in | none, no user accounts |
| Schema owner and migration style | none: the program's own SQLite store is owned by `fastgate-home` |
| Theme modes | none for a web frontend; the terminal view has six colour themes, chosen with `fastgate tui theme <name>` or in its Settings page and saved as `theme` in `tui.toml` in fastgate's home, not in `fastgate.toml`, so fastgate versions without the view never read it and never warn about it |
| Protection tier | none, no public app |
| Gate ladder | `lint typecheck test check` |
| Optional pieces added | none |
| Package stage | published program: prebuilt binaries on GitHub Releases, pinned through mise; `publish = false` for crates.io |
| CI and releases | none yet; the `project-release` skill adds them |
| Versioned parts | `fastgate`, the version in `apps/fastgate/Cargo.toml` `[workspace.package]` (`VERSION_PARTS` in `scripts/release/versions.sh`). Only the `cli` crate takes it; the 24 library crates keep version `0.0.0`, so a landing's raise recompiles one crate and the other programs keep their builds and cached results. Code that reports the product's version reads it in the `cli` crate |
| Licence | MIT OR Apache-2.0: `LICENSE-MIT` and `LICENSE-APACHE` at the root, `license` in the workspace |
| Docs home | `docs/` in this repo, an agent-ks tracker, not committed yet |
| Sibling repos | none; NeuraSutra Studio is a user, not a dependency |
| Studio parity reach | Run for harness changes, its offline Cargo path dependencies, the workspace manifest and lockfile, toolchain and schema. A proved workspace-version-only rewrite leaves parity out. Run parity when the dependency or version proof is unavailable. This avoids running the Studio oracle for changes outside its inputs. |
| Test runner | The active pin runs tests and doctests. With no compatible pin, explain why and run `cargo test`. |
| State machines | the explicit form is an enum with one move function; every allowed move goes through it, with a test for each move (Sid, D8) |
| Skill reach | `skills/` reaches only the `check` rung; `skills/fastgate/templates/` also reaches `fastgate`, whose test loads every template |

## Skeletons

`apps/fastgate/crates/` holds one crate per job. Dependencies point one way. The `config` crate builds the `select` model. The `run` crate uses the configured runs, and `timings` writes through `home`. The `run` and `lint` crates launch children through `process`. The `lint` and `testcode` crates report through `findings`. The `queue` crate depends on `config`, `diag`, `home` and the bounded systemd client in `process`. The `status` crate reads status and publishes per-project insight snapshots after fresh work. It uses the readers of `queue`, `timings`, `home`, `config`, `git`, `process` and `observe`, reports through `diag`, and nothing depends on it but the `cli` and `tui` crates. The `tui` crate only draws, the status document and a run's progress, and holds no numbers of its own; the `cli` crate gives it the gatherer, a run's lines made from its progress model, and the two actions it may take, opening a log and saving the theme. `tree` and `segment` are leaves on sha2. `answer` uses `tree`; `walk` uses `observe`, `answer`, `tree` and `diag`; `passes` uses `segment`, `tree`, `home` and `diag`; `reuse` uses the other five, `home` and `diag`. `cli` uses all but `segment`. `observe` uses `tree` only for the forbidden-name rule.

| Folder | Package | Job |
|---|---|---|
| `cli` | `fastgate` (binary `fastgate`) | the binary: commands, help, JSON output, exit codes |
| `diag` | `fastgate-diag` | one error type: stable code, cause, location, next command, exit class |
| `config` | `fastgate-config` | project and global config into the typed model, with precedence and sources |
| `git` | `fastgate-git` | changed paths, merge bases, blob IDs, worktrees and `--git` names, shallow history |
| `select` | `fastgate-select` | pure: the rule model, the path matcher, selection with reasons |
| `db` | `fastgate-db` | the test PostgreSQL broker. It gives a queue-funded run a copy per test case. Cleanup checks the borrower’s retirement and the database’s ownership marker. |
| `cache` | `fastgate-cache` | verifies pass keys from observed or declared inputs. JUnit command passes require proof of zero retries. Checkout locks cover validation and execution. Failed samples disable reuse until reset. Prune applies project retention. |
| `home` | `fastgate-home` | the `~/.fastgate` layout, its `VERSION`, atomic writes, the SQLite store, and `tui.toml`, the live view's own settings, saved keeping their comments, other keys and file mode |
| `findings` | `fastgate-findings` | what the checkers share: one finding format, a unit's result that passes only on recorded evidence, the text report, SARIF, and a thread pool that keeps item order |
| `lint` | `fastgate-lint` | Runs pinned tools on their own file lists, rejects inputs that changed during a check and translates findings. Under a queue lease, `fastgate lint` checks lint and format over Git changes, and `fastgate typecheck` runs selected checkers in full. Python can opt into `ty`. Rust uses rustfmt and Clippy. An exact declared Clippy invocation can serve both rungs. Cargo uses a per-checkout lint cache outside the source tree. The parity harness also uses the engine. |
| `testcode` | `fastgate-testcode` | reads test code: finds each test by its language's own marks with tree-sitter, measures its length and complexity against the project's limits, finds fixed sleeps and real-clock waits with the fake clock to use instead, and fixed ports, paths, environment changes and database names that break parallel runs, reports findings in the findings crate's format |
| `timings` | `fastgate-timings` | each run's target and case times in the home's store: record, prune to the last 50 runs per target, read medians and percentiles |
| `run` | `fastgate-run` | the runner contract, the Rust, Go and command runners, judging each case against the inventory and its budget, a systemd slice per target, the machine seam a queue fills. Cached and borrowed Rust runs build under the checkout's ignored target/. Go lists top-level cases and uses path-trimmed build artifacts at `cache/<project>/go` in the home unless `GOCACHE` is set. `trimpath = false` opts out, and a trimpath flag in `GOFLAGS` wins. |
| `process` | `fastgate-process` | supervises children in systemd scopes, or retires their whole tree with a subreaper and serial captures when no user manager is available. Captures bounded native output, recovers locked scratch and provides the kernel policy for protected launches |
| `observe` | `fastgate-observe` | records the guarded process tree's input paths with strace, classifies them by kind and origin, and ties the evidence to the run, target and lane. The CLI keeps audit inventories under the project's runs. Only current in-memory evidence can accompany a cache write |
| `status` | `fastgate-status` | the machine's status document behind `fastgate status --machine`: live leases and waiting tickets read without the queue's lock, including speculative work, the machine and fastgate's share from its cgroups, recent runs and times from the store, per-project analytics and insights, speculative CPU time and hit yield, build disk, the masked config and the capabilities. Each part says when it could not be read, so a reader never shows an unread value as zero. A gatherer reads each part on its own clock, so a view that asks every second stays cheap; the case lists, which walk every case row, are read only while a view shows them |
| `tui` | `fastgate-tui` | fastgate's live screens: the status pages and a run's progress. The run view is what `fastgate run` draws on a terminal with no mode flag: phase lines that stay, a spinner line and one bar per running target redrawn in place with no raw mode, so Ctrl-C still stops the run, then a coloured line per target and the verdict; `NO_COLOR` or a dumb terminal gives the same lines plainly. The status view is the one that `fastgate tui` opens, and bare `fastgate` when it is the terminal's foreground job, so a script's empty command still fails with the help: nine pages drawn from the status document with ratatui, a reader thread that asks for a new document once a second, the colour themes, and a help overlay. It reads nothing itself, so every number it shows is one an agent can read with `fastgate status --machine --json` |
| `queue` | `fastgate-queue` | the machine reserve, leases and the queue: one per user, flock'd files under `.fastgate-queue/v1/` in the account's home from the password database, one plan every waiter computes under the strictest live reserve, a run's command started in its own systemd scope by fastgate's launcher, which stays its parent, keeps the floor and ends the whole tree on a cancel, a lease alive while its slice holds a process and kept whenever that cannot be told, measured peaks kept in the home. Named commands and measured command targets can use those peaks for their memory cap. Short measured jobs that fit the edit lane go shortest first until the wait bound gives older jobs precedence. Speculative grants use idle capacity and retire before a foreground grant. |
| `tree` | `fastgate-tree` | pure question-tree values and their bytes: labels, roots, shapes, answers, keys W, X and K, coverage, pass records, the forbidden-name rule |
| `segment` | `fastgate-segment` | the pass store's byte layouts, segments and seals, read by bounds-checked positioned reads |
| `answer` | `fastgate-answer` | reads the live tree: stamps, roots, path, content, link, listing and exec answers, the dated memo |
| `walk` | `fastgate-walk` | turns a recorded question log into a shape and credits its answers across the run |
| `passes` | `fastgate-passes` | the shared pass store at `cache/<project>/tree/`: generations, segments, refusals, quarantines, pending marks, seals, non-blocking compaction and targeted recipe resets. The CLI budgets tree and results passes together. |
| `reuse` | `fastgate-reuse` | the one reuse protocol for every unit kind: a hit at one instant and the attempt lifecycle |
| `cut` | `fastgate-cut` | the pure per-test index and subset decision. It uses `segment` for the seal's case records and postings. The caller supplies the inventory, changed labels, marks, dirty-class lookup and hedge randomness. |

The workspace sets edition 2024, `rust-version = "1.100"`, `unsafe_code = "forbid"` and clippy `all` as warnings, which the lint rung turns into errors. Every crate takes `[lints] workspace = true`. A dependency is declared once in `[workspace.dependencies]` and taken with `<name>.workspace = true`, so one version serves every crate.

## Tripwires

Crossing one obligates the restructure, or a deferral recorded in the tracker (what, until when).

| Tripwire | Restructure |
|---|---|
| A crate with a second job | Split it into its own crate. |
| 10 files in one module folder | Subdivide inside the module. |
| A file over 300 lines | Consider a split. Past 500, `ctl check` warns; a file that stays long on purpose is recorded as `size-cap <path>` under Exceptions. |
| A function over 40 lines | Split it by responsibility. |
| A helper used three times | Extract it and name it. |

## Styling

No web frontend. The terminal view's palettes live in `apps/fastgate/crates/tui/src/theme.rs`: each theme names its colours once, falls back to 256 colours when `COLORTERM` does not say truecolor, and the `terminal` theme uses only the terminal's own 16. A value that could not be read is drawn as `unknown` in the dim colour, never as 0. The run view takes the same themes through `Theme::inline`, which also falls back to the terminal's own 16 colours when neither `COLORTERM` nor `TERM` claims more, and draws plain text in the terminal's own colour. The committed screens in `crates/tui/tests/screens.txt` and `crates/tui/tests/run-screens.txt` are the reference; `FASTGATE_WRITE_SCREENS=1 ctl test fastgate` rewrites them after a deliberate change.

## Exceptions to the standard layout

- `vendor/nextest/` preserves upstream paths. It is outside the local lint and size rules so its diffs stay readable. Keep its licence files and `NOTICE` beside the code, and forbid unsafe code in the compiled fork.
- No `docker/`, `.dockerignore` or data core. The container, database and administration verbs, `ctl build save|start|clean`, `ctl test e2e` and `ctl clean rust` were deleted with the parts they served. `DATA_SVCS`, `SCHEMA_SVCS`, `MIGRATION_PATHS` and `MODIFIER_REQUIRES` in `scripts/common/_lib.sh` are empty.
- `template-core scripts/config/check.sh`: the size and doc-pointer rules batch their reads and use one file inventory. No `compose config` rule, because this repo has no Compose manifest.
- `scripts/gate/build.sh` and `scripts/gate/e2e.sh` stay, because the ladder's rung names are fixed, but their workers went with the Docker stack, so each stops by name. Adapt one before its rung joins the ladder.
- `ctl dev` stays with no app in `scripts/dev/_apps.sh`, because the program has no server to run with reload.
- `template-core scripts/gate/_changed.sh` routes changes to the app's Cargo settings to parity because they share a linker. `LICENSE-MIT` and `LICENSE-APACHE` reach only the `check` rung.
- `tools/parity/` is a separate Cargo package because its tests read a Studio checkout CI does not have. Within a slot it uses the app's Cargo target folder, linker config and matching profiles to reuse dependency artifacts. The alternating-build check is in `scripts/gate/tests/parity-cargo-reuse.sh`. Its test worker runs `scripts/test/parity.sh`, which uses `FASTGATE_PARITY_STUDIO` to find Studio and exits 3 when none is set. The oracle uses Bash and Perl to relay native streams. The version script refreshes parity's separate lockfile in case a dependency takes the workspace version.
- Exit 3 means "could not run" in the copied gate scripts, so a skipped check is never read as a pass. `scripts/test/test.sh` runs a `worker` row through its own worker and exits 3 when one could not run. `scripts/gate/all.sh` runs the rest of the ladder after a rung exits 3, keeps no receipt, and ends with exit 3. `scripts/release/merge.sh` lands nothing on exit 3 and says why.
- `template-core scripts/common/_test-settings.sh`: the local queue gate applies compiler and test-worker caps after resolving CTL settings so an inner worker stays within its verified grant.
- `template-core scripts/gate/_queue.sh`: native tests start Cargo in the app so it loads the linker config. The disposable Go cache uses the queue's capped tmpfs with a verified grant of at least 16 GiB. Runs without that grant use slot disk.
- `template-core scripts/worktree/_trim.sh` and `template-core scripts/worktree/worktree.sh`: trim recognizes Cargo 1.100 and retained native build roots. It keeps the newest modern units, holds checkout and Cargo locks, and skips mounts. Remove trims its freed slot and the weekly scan covers the pool.
- `template-core scripts/gate/_lock.sh`: the checkout lock makes queued waits visible to worktree commands. The queue takes it exclusively for cached tests so input verification can trust the checkout. The legacy lid uses `--expand-environment=no` to preserve arguments.
- `template-core scripts/gate/all.sh` uses the verified pin's native gate when `GATE_NATIVE=1`. Default-on requires green full staged trial landings at 8 and 16 threads. `fastgate.toml` declares the native checks, suites and repository hook. The native Rust suite builds and lists its cases before reuse, then binds each credited case to the live executable content and runtime inputs. An incapable pin or retired native refusal sends the selection through the bounded CTL ladder with reuse off. `template-core scripts/gate/_receipt.sh` publishes queued CTL receipts after the pin and payload both pass, so failed or refused runs cannot supply cached passes.
- `template-core scripts/gate/lint.sh`, `template-core scripts/gate/typecheck.sh`, `template-core scripts/gate/dead.sh`, `template-core scripts/gate/fuzz.sh` and `template-core scripts/gate/perf.sh`: a named compiling rung enters the same guard as the ladder. Lint records each successful workspace Clippy check for that ladder only.
- `template-core scripts/release/merge.sh` gates before the version raise. It checks the exact version-only rewrite and both locked manifests, and otherwise gates the final tree in full with reuse off. Every 25th landing and the release publisher run a full fresh gate. `template-core scripts/test/test.sh`: `_queue.sh` runs fastgate's suite with the verified active pin. `TEST_RESULTS_CACHE=1` keeps the pinned Cargo cache adapter for branch runs with a compatible pin and checkout lock. The test worker partitions available threads and build memory among independent suites.
- `scripts/test/parity.sh` uses the same worker guard so a direct parity command and a ladder rung agree on the resource boundary. The `ctl` dispatch and help changes register the project-owned `gate-queue` verb.
- `template-core scripts/gate/_targets.sh`: the test-only `gate-queue` worker runs the CTL wrapper fixtures in the existing test rung.
- `/docs/` is in `.gitignore`, because the tracker is not committed yet and its files would otherwise widen every changed-only gate run.
- `skills/fastgate/` is the agent skill for fastgate, beside the program so a changed flag and its skill text land in one merge.
- The root `.cargo/config.toml` sets `FG_TEST_RUNTIME` to `apps/fastgate/target/fixture-runtime` for every Cargo process in the checkout, and in a slot without its own copy, so every test build, a focused or hand-run one included, takes scratch from a fixture folder and never the account's. It is committed, not in `.env`, because it must hold for every Cargo process. A value already in the environment wins. Only test builds read it: the process crate's own tests, or the `test-scratch` feature, which every crate that uses `fastgate-process` turns on for its tests with a dev-dependency, as a test checks. A change to it runs every rung, because no owner rule names it.

## Stack

| Area | Pick |
|---|---|
| Language | Rust 1.100.1 with clippy and rustfmt, pinned in `rust-toolchain.toml` and `.mise.toml`. Wild 0.11.0 links x86_64 Linux dev and test builds faster. The stripped release profile uses the toolchain driver. `ctl setup` installs the linker pin. |
| Argument parser | clap 4.6.10 |
| Config readers | toml 1.2.3 (with spans), jsonc-parser 0.34.0 in strict mode, serde 1.0.229, serde_json 1.0.154 |
| Globs | globset 0.4.22, one engine for rules and includes |
| Test reports | quick-xml 0.42.0, for the JUnit files runners write |
| JSON Schemas | schemars 1.2.3, generated from the config types |
| Test helpers | tempfile 3.27.0; regex 1.13.2, which checks the duration and name patterns against their checks; jsonschema 0.63.2, which checks sample documents against the committed schemas and the loader |
| Test runner | Rust defaults to fastgate's runner, with one cgroup per case under the target scope. See `vendor/nextest/NOTICE`. `nextest` selects external cargo-nextest 0.9.152. |
| Async runtime | Tokio 1.54.1 for the vendored nextest executor, so the fork retains its scheduler and event loop |
| Config | `.env` from `.env.template` |
| Observed inputs | host strace 7.0 on Linux, used by `fastgate audit` and recorded whole-command runs |
| Protected launch policy | landlock 0.4.8 and seccompiler 0.5.0, for file and socket restrictions and IPC refusal through safe Rust bindings |
| Terminal view | ratatui 0.30.2 with crossterm 0.29 through its `crossterm_0_29` feature |
| Settings writer | toml_edit 0.25.21, which saves the view's theme in `tui.toml` and keeps the file's comments |
| Dev | mise, jq 1.8.2, Bun 1.4.5 for the CTL wrapper fixtures, Go 1.27.4 for native runner fixtures |

Crates added beyond this list, with their reasons: `apps/fastgate/README.md`, § Stack additions.

`apps/fastgate/schemas/` holds the committed JSON Schemas: `fastgate.schema.json` for the merged project config, `fastgate.fragment.schema.json` for an included file or `fastgate.extra.json`, and `fastgate.global.schema.json`, which `fastgate config schema`, `--fragment` and `--global` print and a test compares; and `commands/`, one schema per command's `--json` document, each `allOf` the shared `envelope.json`.

## Commands

`ctl --help` lists every verb, and `ctl <verb> --help` explains one. The list is not copied here, because a copy drifts from the router.

Green means a `ctl gate` run passed that covered the whole change: a plain `ctl gate` while all of the work is uncommitted, and `ctl gate --delta <base>` once any of it is committed, where `<base>` is the commit the work started from. The gate runs lint, typecheck and test on the apps the changes reach, `check` always, and every rung on every app when shared tooling or a path with no owner rule changed. The owner rules name the documentation that reaches only `check`. `scripts/gate/_changed.sh` holds the owner rules, and `scripts/gate/_targets.sh` holds the apps. `ctl merge` sets the version of each part in `VERSION_PARTS` whose paths the branch changed. Run `ctl gate --all` only when the selection itself is in doubt. The legacy gate takes one machine lock. After the lead activates a local pin, heavy workers take verified fastgate grants and only legacy uses that serial lock.

`ctl gate`, `ctl test` and `ctl merge` take their own heavy-run locks. Queued runs share the old full-suite and CTL gate locks until their exact receipt settles, so older exclusive takers wait. Run CTL directly, with no outer `flock -o`. Run raw Cargo and other heavy commands through `ctl gate-queue run -- <command>` or `ctl gate-queue legacy -- <command>`.

`ctl gate-queue trial` uses an explicit staged pin. A trial in this checkout can measure native gates or landings at another budget. `ctl gate-queue pin` stages a build from a landed main commit outside the repo. The lead runs `activate` after the machine has drained. Activation checks every slot HEAD, including detached slots. A slot passes if it lacks the first queue commit `95f46ef7` or contains the fence commit `8ca4ccad`. Pre-queue gates take the CTL lock exclusively. Queue-capable slots need the fence to keep those gates from overlapping with queued work.

For rollback, save the executable path after `active pin:` in `ctl gate-queue status` as `<active pin>`. Run `ctl gate-queue deactivate` to pause admissions and wait up to ten minutes. If it times out, check `ctl gate-queue status` and list the pin's waiting jobs with `<active pin> queue`. Cancel each CTL run still waiting with `<active pin> queue cancel RUN`. Let running jobs finish, then run `ctl gate-queue deactivate` again. Exit 3 with “deactivation is draining” means retry after the drain finishes. Use `ctl gate-queue legacy` after the queue's old scopes and other heavy work have retired.

An unresolved run keeps legacy closed. Use `ctl gate-queue settle RUN` to check and archive an exact terminal receipt. For an incomplete receipt, use `ctl gate-queue settle --not-launched RUN` to check that the payload never started and the exact queue entry and systemd units are gone. For a run that started but left no verdict, such as one killed for memory, use `ctl gate-queue settle --retired RUN`; it checks that the queue entry and systemd units are gone and archives the run as could-not-run, never as a pass.

`ctl test gate-queue` runs the wrapper fixtures selected by the test rung. The opt-in live fixtures use a staged pin and their own activation state. They exercise the real systemd scopes and the account queue. Set `FG_GATE_TEST_PIN` to the installed pin key and `FG_GATE_TEST_BINARY` to its absolute binary path, then run:

```sh
TEST_MEMORY=1G ./ctl gate-queue legacy -- bun --no-env-file test ./scripts/gate/tests/queue-live.test.ts
```

The TESTING section of `.env` sets the cores, the compiler jobs and the memory budget of every gate and test run. The RUST section sets the debug info of the dev and test builds `ctl` starts. Keep it empty, so a cargo you run yourself builds the same way. Leave incremental compilation on for workspace crates so small edits build quickly. The workspace disables it for dependencies because their inputs rarely change and their incremental state adds writes to a fresh build. Never export one `CARGO_TARGET_DIR` for every checkout, because the checkouts then wait on one build lock and rebuild each other's crates.

The rungs the gate runs are the `Gate ladder` row above and `RUNGS` in `scripts/gate/all.sh`. `ctl check` fails when the two differ, because the audit reads the row and the gate runs the list. To switch on `dead`, `audit`, `build` or `e2e`, add the name to both, in ladder order, with Sid's yes. `clones`, `fuzz` and `perf` run by name and are never listed. A project verb is a `scripts/<group>/<name>.sh` worker plus a `run` line and a help row in `ctl`, so `ctl --help` shows it.

## Review passes

A review pass is a check by a second party, a person or another model, on a frozen state. A pass runs on approval, because it spends a second party's time. `every round` means run it at that cadence without asking. `on request` means wait for a yes each time. When a pass's moment comes, offer it in one line with its reason. The moments are in the `project-testing` skill, `references/04_review.md`.

| Pass | Runs through | Standing rule |
|---|---|---|
| Adversarial review | A second model in its own shell, for example Codex | `on request` |
| The audit | The `project-setup` skill, audit mode | `on request` |
| Security review | not yet | `on request` |
| Instruction review | The `instruction-writing` skill's rubric | `on request` |

## Deciding alone

- Decide and keep going: names, crate layout, wording, test names, the order of steps.
- Decide and record in the subtask that owns it: a structural or default choice, with its reason. A choice about the repo's shape also goes here, under its section, because an unrecorded choice reads as drift at the next audit.
- Ask Sid: anything that publishes, a change to how Studio or another project works outside the testbed, a change of scope, and a change to a recorded choice above.

## Escalation

For any structural decision this brief does not cover, or when a rule here looks wrong, load the `project-setup` skill and follow it. Do not improvise a pattern inline, because a pattern with no home cannot be found by the next agent. The `project-testing` skill's `references/04_review.md` is the full catalogue of review passes.
