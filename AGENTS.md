# fastgate — agent brief

fastgate is one Rust command-line program that selects, builds, tests, lints and caches for every major language, for coding agents working across many worktrees and projects. The repo holds one app, the program at `fastgate/`. It is open source under the MIT licence and ships as prebuilt binaries on GitHub Releases.

This brief is a contract: audits compare the repo against the tables below, not against a general standard. Keep it matching reality. Update it in the same change that re-decides a choice, because a brief that lags the code is read as drift at the next audit.

## Start here

- The work is tracked in `../fastgate-docs/`, a separate repo beside this one that is not published: an agent-knowledge-system project. The umbrella issue is `../fastgate-docs/data/issues/<date>-fast-gate/`: read its `issue.md`, then `plans/01_build-fast-gate/overview.md`. Load the `agent-ks:agent-ks-issues` and `agent-ks:agent-ks-cli` skills before you edit the tracker, and run `agent-ks --config-dir ../fastgate-docs/config check issues` after.
- Edit the tracker only in `../fastgate-docs/`, never a copy, and commit there on its `main`, because every session reads it from that one checkout. It is its own repo, so a tracker edit never blocks a merge here, and nothing in it ships with fastgate.
- Test repos live in `../fg-test-repo/`: disposable copies of other projects, for testing and benchmarking fastgate on code that is not its own. Read its `README.md` before you run anything there, because a copy can share its original's Compose name and ports until its `.env` is isolated. Never push from a copy.

## Hard limits

- No push, no version tag and no release without the maintainer's yes, because this repo is public and a version tag publishes a release.
- Never push or merge anything into another project, and never touch its databases, stored objects or buckets, because they hold real data.
- Never read a `.env` file, because it can hold credentials.
- Only the maintainer marks an issue or a subtask `done` or `dropped`.

## Working rules

These bind every agent on every change.

- `ctl` is the only way to set up, test and gate this repo. The full gate runs the ladder under a shared memory limit and records the result.
- Keep settings in the ignored root `.env`, grouped by kind with two-line hash headers. Read `.env.template` for the contract.
- Measure each stage before and after, on a warm testbed, and record the numbers in its subtask.
- Pin every tool version from a live source, never from memory.
- Keep crates small, one job each. A crate joins the workspace in the stage that first needs it. When the code cannot be sure of an answer, return an error, because a wrong answer that looks right cannot be caught later. A check that could not run never reports a pass.
- Documentation points at code, never the reverse. A code comment never names a doc page, a plan, a tracker issue or a skill file, because those move and renumber and no test reads comments; write the rule into the comment instead. `ctl check` fails code that names a skill page or a tracker issue. `README.md` and `AGENTS.md` are the entry doors and may point anywhere.
- Every git worktree lives in a slot, `.worktrees/slot-<n>` in this repo, and nowhere else, because a slot reuses its warm builds and git ignores it. Pull the default branch in the main tree first, because `ctl worktree create <branch>` starts the branch from the main tree's HEAD. Create one with `ctl worktree create <branch>`, which prints the slot's path, not `git worktree add`, because only `ctl` puts a branch on a slot with its own ports. Free it with `ctl worktree remove <branch>` once the main tree has merged the branch, so the next worktree can take the slot. A free slot has no branch checked out, so never park a placeholder branch in one. Never move or delete a slot, because its fixed path keeps its builds valid. `ctl test` and `gate` refuse in the main checkout, because its builds are cold; `WORKTREE_ONLY=0` lifts that only for a checkout with no slots, such as CI.
- Load the `project-testing` skill before you write or fix a test, run or debug `ctl gate`, change the ladder, or offer a review pass, because the rules for those live there and this brief holds only this repo's choices. Load the `project-setup` skill for where things go and how they connect. Load the `project-release` skill before you add CI or a GitHub workflow, publish anything, or make or check a tag or a release, because what counts as a release and the registries' setup live there.
- Run focused tests for what you change. Run the full ladder when the lead asks for it.
- Leave `fastgate/VERSION` alone on a working branch. `ctl merge <branch>` raises versions and checks the merged tree before it fast-forwards. Merge only when the maintainer authorizes the merge.
- Keep this file to current facts: what to do, with its reason. Git holds the history, and the tracker holds plans and deferrals. `ctl check` fails a brief over 200 lines, all briefs over 32 KiB together, or a date in a brief.

## Recorded choices

| Axis | Choice |
|---|---|
| Product | one CLI; no general backend service, frontend, desktop or mobile app, data engine or operator plane. The queue admits work across checkouts. An unchanged test target or typecheck unit answers from its last pass. With the trial `reuse = "opened"`, an edit reruns only the Vitest or Jest test files and Linux Rust cases whose opened files changed. |
| App shape | the `<cli>` surface: a Cargo workspace at `fastgate/`, crates under `fastgate/crates/`, gate target `fastgate` |
| Development sign-in | none, no user accounts |
| Schema owner and migration style | none: the program's own SQLite store is owned by `fastgate-analytics` |
| Theme modes | none for a web frontend; the terminal view has six colour themes, chosen with `fastgate tui theme <name>` or in its Setup page and saved as `theme` in `tui.toml` in fastgate's home, not in `fastgate.toml`, so fastgate versions without the view never read it and never warn about it |
| Protection tier | none, no public app |
| Gate ladder | `lint typecheck test check` |
| Optional pieces added | none |
| Package stage | published program: prebuilt binaries on GitHub Releases; `publish = false` for crates.io |
| CI and releases | `.github/workflows/release-fastgate.yml`, part `fastgate`: a version tag `v<x.y.z>` builds six systems, tries each file on its own kind of machine and publishes a GitHub Release; `v<x.y.z>-<name>` does the same and publishes nothing. Nothing else starts a build. `install.sh` at the root installs a release. `scripts/release/try-binary.sh` is the try |
| Versioned parts | `fastgate` from `fastgate/VERSION`. The CLI and libraries keep Cargo version `0.0.0`. Release builds embed the product version. Dev and test binaries look it up at runtime. A version raise keeps their bytes. |
| Licence | MIT: `LICENSE` at the root, `license` in the workspace |
| Docs home | `../fastgate-docs/`, its own unpublished repo beside this one: the agent-ks tracker, committed on its `main` |
| Sibling repos | none |
| Test runner | `ctl test` runs `cargo test --workspace --locked --no-fail-fast` under the template memory lid, including doctests. |
| Benchmarks | `ctl aws` runs `scripts/bench/` on AWS servers tagged `project=fastgate`: one, or several side by side, each with a name. Projects that are not public stay in the folder `BENCH_PRIVATE_DIR` names, never in this repo, because it may be published. |
| State machines | the explicit form is an enum with one move function; every allowed move goes through it, with a test for each move |
| Gate selection | The app owns its Cargo workspace and Rust suites. Licences, `fastgate/VERSION` and skill prose reach only the check rung. Skill templates reach the app because its tests read them. Paths with no owner run the full ladder. |

## Skeletons

Keep dependencies acyclic in `fastgate/crates/`. Start supervised child processes in `fastgate-exec` so the same backend owns capture and retirement; a plain helper such as `git` starts through `fastgate_base::launch`, which registers it with the same child register. Use `fastgate-workspace` for config, project detection, selection and verified Git facts. Use `fastgate-store` for the home's layout and `fastgate-analytics` for persisted run records and timings. Keep the `status` document types in the `status` crate because the TUI reads them directly. Crates live in folder groups by job (`interface`, `engine`, `project`, `data`, `checks`, `lang`, `services`, `shared`), and a new crate goes in the group that matches its job.

`fastgate/crates/dependencies.toml` lists the workspace packages each crate may depend on, and `ctl check` fails on any edge it does not list. Crates never re-export each other's items, because a re-export lets a third crate use an edge the file does not list; `ctl check` fails a `pub use` of another workspace crate.

| Folder | Package | Job |
|---|---|---|
| `interface/cli` | `fastgate` (binary `fastgate`) | the binary: commands, help, JSON output, exit codes |
| `shared/diag` | `fastgate-diag` | stable diagnostics, tool findings, unit results and SARIF |
| `shared/base` | `fastgate-base` | small helpers with no domain types beyond the run ID: safe file open, bounded read and its worker pools, atomic write, file locks and file identity, child launch and the process-wide register of direct children, a process named by its ID and birth on every platform and a wait for its exit, who started a command with the one table of known agents, `/proc` stat fields and the boot ID, parsers for the kernel's text files, hex, the clock and monotonic deadlines, the `FASTGATE_*` variable names, the credential-name rule, the secret-name rule, the path glob dialect, the byte and duration formatters, the executable lookup, and the amount and duration parsers |
| `project/workspace` | `fastgate-workspace` | project and global config, manifest discovery, Git facts, worktrees and selection |
| `services/db` | `fastgate-db` | the test PostgreSQL broker. It gives a queue-funded run a copy per test case. Cleanup checks the borrower’s retirement and the database’s ownership marker. |
| `engine/cache` | `fastgate-cache` | keeps the index of the checkout's files, keys targets by it or by declared inputs, and preserves pass records, input rechecks and sampling. `run` and `gate` reuse the pass of every unchanged whole target, steps and wrappers included. A typecheck unit's key holds the content of the files its tool opens and only the names of the others. It also keeps the one record of what each test opened, for every runner that gives one. `--no-cache` turns reuse off, and `--cache-shadow` runs every target fresh and records what reuse would have done. Prune applies project retention. |
| `data/store` | `fastgate-store` | the home: where it is, its layout and `VERSION`, project IDs, case keys, run logs, and the checkout lock that standalone runs share and a gate holds alone |
| `data/analytics` | `fastgate-analytics` | the SQLite store and its migrations, case and target timings, every command's cost with the causes of its failures, the totals per day, the sums per local hour, day, starter and project and what each whole disk took, kept for the newest 92 days that have commands, the home status behind `fastgate home`, and per-project insights, which take plain run records and never queue types |
| `checks/lint` | `fastgate-lint` | Runs pinned tools on their own file lists, rejects inputs that changed during a check and translates findings. Under a queue lease, `fastgate lint` checks lint and format over Git changes, and `fastgate typecheck` runs selected checkers in full. Ruff, mypy, ty, tsc, oxlint and oxfmt live in its `tools` module, grouped by language, and the engine asks that module about them; Python can opt into `ty`. `run::basis` says what a pass of tsc, mypy or ty rests on, and each run reports what its tool read; the CLI joins both with the stored passes of `engine/run`. A language crate adds its own tools through the `Language` hook the CLI registers, and a tool that writes artifacts gets a per-checkout lint cache folder outside the source tree. |
| `engine/run` | `fastgate-run` | the runner contract, the command runner, judging each case against the inventory and its budget, the run's unit from the host's isolation backend, the machine seam a queue fills, and the `Language` and `Builds` hooks a language crate fills, which the CLI registers. Its guard refuses a run only where the host's backend reports a memory cap it cannot hold. It starts, ends and retires every producer through exec's producer home, so it keeps no `target_os` fork; `ctl check` fails one in run, in the queue outside its machine module, and anywhere in the CLI, except the forks `scripts/config/platform-forks.txt` lists with their reason |
| `engine/link` | `fastgate-link` | the link between a coordinator and the worker it starts: the worker's sealed report, its live events and the proof that its parent is the coordinator its plan names, the one place that knows how a platform carries them |
| `engine/opens` | `fastgate-opens` | which files a program and all that it starts open, look for and list, or why nobody can tell: the one crate with `unsafe` code, all of it in `src/linux/kernel.rs`. Linux records; macOS and Windows say that they cannot |
| `engine/exec` | `fastgate-exec` | supervised children: the producer home, one neutral start, kill, retire and sample per backend, with bounded capture, retirement and scratch ownership. The isolation layer, the one place that knows how a platform holds a process tree: the closed set of backends (on Linux `systemd` slices through the user manager and `group`, fastgate's own subreaped trees; on Windows `job`, Job Objects nested from a run Job its launcher holds; on macOS `darwin`, a session its launcher leads with process groups inside), the unit a run makes or runs inside with the limits read back from it, the unit and stop state machines, and the host's load, memory and pressure readings. Also the disks behind a folder: the kernel's count of what each took, and its wear, asked of the udisks service with password prompts off and never by a run. What the host's backend can enforce, read from its probes on every platform, and the one rule that turns a request and the guard into a yes or a refusal. A plain helper starts through `fastgate_base::launch` |
| `data/status` | `fastgate-status` | the machine's status document behind `fastgate status --machine`: live leases and waiting tickets read without the queue's lock, the machine and fastgate's share from its cgroups, recent runs and times from the store, every kept command with its cost and causes, the totals per day, the disks, per-project analytics and the cached insights copied into its own types, build disk, the masked config and the capabilities. Each part says when it could not be read, so a reader never shows an unread value as zero. A gatherer reads each part on its own clock, so a view that asks every second stays cheap; the case lists, which walk every case row, and the activity, the kept commands added up per hour, day, starter and project, are read only while a view shows them |
| `interface/tui` | `fastgate-tui` | fastgate's live screens: the status pages and a run's progress. The run view is what `fastgate run` draws on a terminal with no mode flag: phase lines that stay, a spinner line and one bar per running target redrawn in place with no raw mode, so Ctrl-C still stops the run, then a coloured line per target and the verdict; `NO_COLOR` or a dumb terminal gives the same lines plainly. The status view is the one that `fastgate tui` opens, and bare `fastgate` when it is the terminal's foreground job, so a script's empty command still fails with the help: eight pages drawn from the status document with ratatui, each a model of rows that one shared frame draws, a reader thread that asks for a new document once a second, the colour themes, a help page, and the text of `tui.toml`, which the CLI reads and writes. It reads nothing itself, so every number it shows is one an agent can read with `fastgate status --machine --json` |
| `engine/schedule` | `fastgate-schedule` | the queue's scheduling rules with no I/O: ticket and lease records, the budget a reserve leaves, requests and asks, and the plan that says which waiters start now and why each other one waits. The queue reads the host, the files and the clocks and hands the numbers in |
| `engine/queue` | `fastgate-queue` | one CPU and memory lease funds a run's target workers and compiler work. One queue per user uses standard file locks under `.fastgate-queue/v5/` in the account's home from the password database. Every waiter plans under the strictest live reserve. Every platform starts a run the same way: the starter spawns `fastgate __launch`, which gates the payload until admission authorizes it, stays the command's parent, keeps the floor and ends the whole tree on a cancel. On Linux the run's tree is its systemd slice or the process group its launcher leads; on Windows and macOS the launcher makes the lease's unit through exec's backend, and the launch record keeps that unit whole. The queue keeps a lease charged while its unit holds a process or retirement is uncertain. Platform code lives only in its `machine` module and `disk.rs`, and `ctl check` fails a `target_os` fork anywhere else in the queue. Verified peaks inform admission. Declared memory sets the run's cap. The queue serves older requests once they reach the wait bound. |
| `lang/rust` | `fastgate-lang-rust` | Rust and Cargo behind the run's and lint's hooks: the crate graph a change reaches, the one `cargo metadata` reader, what a Rust target's reused pass is keyed by, the libtest runner, the compiler job limit, and Cargo's output placement: a linked Git worktree takes turns with the others on build folders in the home, and any other checkout keeps Cargo's normal layout unless a positive RAM budget opts eligible runs into one target directory on an existing tmpfs. Once a day, after a run's answer, it removes old versions from Cargo's incremental folders there. Lint checks Rust with rustfmt and Clippy from the toolchain `rust-toolchain.toml` pins. An exact declared Clippy invocation can serve both rungs. |
| `lang/go` | `fastgate-lang-go` | Go behind the run's `Language` hook: the `go test` runner, which reads the cases and results from Go's JSON stream and decides when Go's saved results may answer, its build cache, path-trimmed at `cache/<project>/go` in the home unless `GOCACHE` is set, and its link folder `cache/<project>/go-tmp` unless `GOTMPDIR` is set. `trimpath = false` opts out, and a trimpath flag in `GOFLAGS` wins. |
| `lang/python` | `fastgate-lang-python` | pytest behind the run's `Language` hook: finds the project's Python, spreads the test files over processes and reads `reporters/pytest/`. File times: `cache/<project>/pytest` |
| `lang/web` | `fastgate-lang-web` | the Vitest, Jest and Bun runners: one start of the project's own tool for each target, read through `fastgate/reporters/` or Bun's JUnit file, and what a pass depends on in `node_modules`. A recorder in `reporters/opened/` gives what each Vitest or Jest test file opened, for the versions it was tried with; its README says which runners have this and why. Jest's cache is `cache/<project>/jest` in the home |
| `lang/cmake` | `fastgate-lang-cmake` | CMake and CTest behind the run's `Language` hook: the build folder it keeps for each checkout and each set of options at `cache/<project>/cmake` in the home, the build, the changes file times do not show, and the runner that reads CTest's own list and report |
| `lang/dotnet` | `fastgate-lang-dotnet` | `dotnet test`, once for each target: which solution it runs, the TRX report of each module, a compiler server of its own, and what a pass depends on in the SDK and NuGet settings |
| `lang/unity` | `fastgate-lang-unity` | the Unity Editor's test runner; it only recognises its targets so far, and the config loader refuses them with `FG2040` |
| `checks/slop` | `fastgate-slop` | deterministic checks for agent-degraded code: `fastgate drift`'s test-weakening and fix-churn findings, read from Git, and the `HealthAnalyzer` trait an optional code-health analyzer implements |
| `engine/remote` | `fastgate-remote` | placeholder with no code: running queued work on other hosts |
| `interface/hooks` | `fastgate-hooks` | placeholder with no code: agent edit hooks, Git hooks and watch mode |
| `interface/ci` | `fastgate-ci` | placeholder with no code: CI annotations, SARIF upload and the cache between CI runs |
| `checks/review` | `fastgate-review` | placeholder with no code: model-based review checks |

The workspace sets edition 2024, `rust-version = "1.100"`, `unsafe_code = "forbid"`, `unreachable_pub` and clippy `all` as warnings, which the lint rung turns into errors. Every crate takes `[lints] workspace = true`, but `engine/opens`, whose own table denies `unsafe_code` outside the file of kernel calls. A dependency is declared once in `[workspace.dependencies]` and taken with `<name>.workspace = true`, so one version serves every crate.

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

No web frontend. The terminal view's palettes live in `fastgate/crates/interface/tui/src/theme/`: each theme names its colours once, falls back to 256 colours when `COLORTERM` does not say truecolor, and the `terminal` theme uses only the terminal's own 16. With `NO_COLOR` the view has no colour, and a sign or a word always says what a colour says. A value that could not be read is drawn as `unknown` in the dim colour, never as 0. The run view takes the same themes through `Theme::inline`, which also falls back to the terminal's own 16 colours when neither `COLORTERM` nor `TERM` claims more, and draws plain text in the terminal's own colour. The committed screens in `crates/interface/tui/tests/screens/` and `crates/interface/tui/tests/run-screens.txt` are the reference; `FASTGATE_WRITE_SCREENS=1 ctl test fastgate` rewrites them after a deliberate change.

## Exceptions to the standard layout

- This CLI has no Compose stack or local data core. The template's data-service and schema settings are empty. So the repo keeps no `data/` folder: `.env.template` declares no `DATA_DIR`, and `ctl check` checks that folder only when `DATA_SVCS` names a service.
- `ctl test` and `ctl gate test` share the Rust worker. The full ladder takes the template's per-user lock and memory lid. A focused test also uses the lid. The scope preserves dollar signs in command arguments and closes gate lock descriptors before running tools. The Rust test worker uses umask 077 for private fixtures. From the Cargo workspace, run raw commands as `../scripts/common/memory-scope.sh -- cargo …`.
- The template's parts for things this repo lacks are deleted; copy them back from the template if one arrives. They are: `scripts/test/_test-database.sh`, the database worker and the Python, Bun and Go arms of `scripts/test/test.sh`, with the `db`, `workers`, `worker` and `vitest` words of `scripts/gate/_targets.sh`; the migrations step and the `apps/*/config.yaml` rules of `scripts/config/check.sh`; the data core and stack sections of `scripts/config/status.sh`; the rungs `dead`, `build`, `e2e`, `fuzz` and `perf` of `scripts/gate/`, with the `e2e` arm of `scripts/test/test.sh`; and the verbs `ctl dev`, `ctl stop` and `ctl ps`, with `scripts/dev/` and `scripts/config/_validate-env.sh`, because fastgate has no server to start. Leave all of them out when you sync the template. `ctl check` compares the files in `scripts/common/` with the template, so two of them keep parts nothing here uses: `_test-settings.sh` reads `TEST_DB_WORKERS`, and `_lib.sh` holds `health_table`, `list_configs`, `list_presets` and `or_none`.
- `scripts/bench/projects/configs/files/` holds links to the reporters in `fastgate/reporters/`, so the benchmarks test the ones that ship. `ctl aws push` packs the files they name.
- fastgate is the repo's only app, so its Cargo workspace sits in `fastgate/` at the top level instead of `apps/fastgate/`. The gate target `fastgate` names that folder, and the version step reads `fastgate/VERSION`. `ctl check`, `ctl status`, `ctl setup` and the opt-in `audit` rung read `fastgate/` as well as `apps/`. The `clones` rung, run by name, reads only `fastgate/`.
- `doc-pointer scripts/common/_container-logs.sh` keeps the copied helper's link to the template documentation, so the helper stays identical to the template.
- `scripts/config/check.sh` batches source size, doc pointer and platform fork checks through `scripts/config/_source-checks.sh`. Run the helper's fixtures with `bun --no-env-file test scripts/gate/tests/check-source.test.ts` when changing those checks.
- `scripts/config/check.sh` checks the crate layering through `scripts/config/_crate-checks.sh`: it reads `cargo metadata --no-deps --offline` for the edges between workspace packages and greps each crate's `src/` for a `pub use` of another workspace crate.
- `scripts/config/check.sh` reports an informational line count for tracked and unignored Rust under `apps/`, `fastgate/`, `tools/` and `vendor/`, including tests and vendored Rust. There is no Rust line cap. Neon's bloat-auditor reviews milestones for redundancy and over-engineering.
- `template-core scripts/gate/typecheck.sh`: after the host `cargo check`, the rust branch runs `cargo check --workspace --all-targets --no-default-features --target <t>` with `-D warnings` for each target in the app's `rust-toolchain.toml` `targets`, because the binaries ship for macOS and Windows and only a cross check proves code that only Linux uses stays behind its `cfg`. A repo with no `targets` runs only the host check. Default features are off because bundled SQLite needs a C cross compiler. A target the toolchain lacks exits 3.
- `skills/fastgate/` is the agent skill for fastgate, beside the program so a changed flag and its skill text ship together.
- `fastgate/.cargo/config.toml` sets `FG_TEST_RUNTIME` to `fastgate/target/fixture-runtime` for every Cargo process in the workspace, so every test build, a focused or hand-run one included, takes scratch from a fixture folder and never the account's. It is committed, not in `.env`, because it must hold for every Cargo process. The same file leaves full text search and R-trees out of the bundled SQLite, because no query uses them, and sets the Wild linker, and `fastgate/rust-toolchain.toml` beside it pins Rust, so the app owns its whole toolchain. A value already in the environment wins. Only test builds read it: the process crate's own tests, or the `test-scratch` feature, which every crate that uses `fastgate-exec` turns on for its tests with a dev-dependency, as a test checks.

## Stack

| Area | Pick |
|---|---|
| Language | Rust 1.100.1 with clippy and rustfmt, pinned in `fastgate/rust-toolchain.toml` and `.mise.toml`. The toolchain file also lists the `aarch64-apple-darwin` and `x86_64-pc-windows-msvc` targets, which the typecheck rung checks. Wild 0.11.0 links x86_64 Linux dev and test builds faster. The stripped release profile uses the toolchain driver. `ctl setup` installs the linker pin. |
| Argument parser | clap 4.6.10 |
| Config readers | toml 1.2.3 (with spans), jsonc-parser 0.34.0 in strict mode, serde 1.0.229, serde_json 1.0.154 |
| Globs | globset 0.4.22, one engine for rules and includes |
| Test reports | quick-xml 0.42.0, for the JUnit files runners write |
| JSON Schemas | schemars 1.2.3, generated from the config types |
| Test helpers | tempfile 3.27.0; regex 1.13.2, which checks the duration and name patterns against their checks; jsonschema 0.63.2, which checks sample documents against the committed schemas and the loader |
| Product Rust runner | Cargo builds and lists libtest harnesses for one process per case. Each native case has a process group under its target's allocation on Linux. One Cargo call over the target's packages runs the doctests, with fastgate standing in for `rustdoc` to say whose suite follows. |
| Config | `.env` from `.env.template` |
| Terminal view | ratatui 0.30.2 with crossterm 0.29 through its `crossterm_0_29` feature |
| Settings writer | toml_edit 0.25.21, which saves the view's theme in `tui.toml` and keeps the file's comments |
| Dev | mise, jq 1.8.2 and Go 1.27.4 for native runner fixtures |

Crates added beyond this list, with their reasons: `fastgate/README.md`, § Stack additions.

`fastgate/schemas/` holds the committed JSON Schemas: `fastgate.schema.json` for the merged project config, `fastgate.fragment.schema.json` for an included file or `fastgate.extra.json`, and `fastgate.global.schema.json`, which `fastgate config schema`, `--fragment` and `--global` print and a test compares; and `commands/`, one schema per command's `--json` document, each `allOf` the shared `envelope.json`.

## Commands

`ctl --help` lists every verb, and `ctl <verb> --help` explains one. The list is not copied here, because a copy drifts from the router.

Use `./ctl test fastgate -- <filter>` for a named test and `./ctl gate` for the uncommitted change. Run `./ctl gate --delta main` for branch commits or `./ctl gate --all` when the lead asks for the entire ladder. The lint rung runs rustfmt and Clippy. Typecheck runs `cargo check`. The test rung runs the Rust workspace suite and doctests under the memory lid. The check rung covers the repository layout, environment contract and source checks. Exit 3 means a check could not run. It gives no green receipt.

The TESTING section of `.env` sets the cores, the compiler jobs and the memory budget of every gate and test run. The RUST section sets the debug info of the dev and test builds `ctl` starts. Keep it empty, so a cargo you run yourself builds the same way. Leave incremental compilation on for workspace crates so small edits build quickly. The workspace disables it for dependencies because their inputs rarely change and their incremental state adds writes to a fresh build. Never export one `CARGO_TARGET_DIR` for every checkout, because the checkouts then wait on one build lock and rebuild each other's crates.

The rungs the gate runs are the `Gate ladder` row above and `RUNGS` in `scripts/gate/all.sh`. `ctl check` fails when the two differ, because the audit reads the row and the gate runs the list. Get the maintainer's approval before enabling another rung. `clones` runs by name and is never listed. A project verb is a `scripts/<group>/<name>.sh` worker plus a `run` line and a help row in `ctl`, so `ctl --help` shows it.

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
- Ask the maintainer: anything that publishes, a change to how another project works outside the testbed, a change of scope, and a change to a recorded choice above.

## Escalation

For any structural decision this brief does not cover, or when a rule here looks wrong, load the `project-setup` skill and follow it. Do not improvise a pattern inline, because a pattern with no home cannot be found by the next agent. The `project-testing` skill's `references/04_review.md` is the full catalogue of review passes.
