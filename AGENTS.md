# fastgate — agent brief

fastgate is one Rust command-line program, at `fastgate/`, that picks, runs and judges the checks a change needs. `README.md` says what it does, how to use it and how fast it is. This brief holds the rules for working on it.

This brief is a contract: audits compare the repo against the tables below, not against a general standard. Keep it matching reality. Update it in the same change that re-decides a choice, because a brief that lags the code is read as drift at the next audit.

## Start here

- The work is tracked in `../fastgate-docs/`, a separate repo beside this one that is not published: an agent-knowledge-system project. The umbrella issue is `../fastgate-docs/data/issues/<date>-fast-gate/`: read its `issue.md`, then `plans/01_build-fast-gate/overview.md`. Load the `agent-ks:agent-ks-issues` and `agent-ks:agent-ks-cli` skills before you edit the tracker, and run `agent-ks --config-dir ../fastgate-docs/config check issues` after.
- Edit the tracker only in `../fastgate-docs/`, never a copy, and commit there on its `main`, because every session reads it from that one checkout. It is its own repo, so a tracker edit never blocks a merge here, and nothing in it ships with fastgate.
- Test repos live in `../fg-test-repo/`: disposable copies of other projects, for testing and benchmarking fastgate on code that is not its own. Read its `README.md` before you run anything there, because a copy can share its original's Compose name and ports until its `.env` is isolated. Never push from a copy.

## Hard limits

- No push, no version tag and no release without the maintainer's yes, because this repo is public and a version tag publishes a release.
- Never push or merge anything into another project, and never touch its databases, stored objects or buckets, because they hold real data.
- Never read a `.env` file, because it can hold credentials.
- Only the maintainer marks an issue `done`, or anything `dropped`, because that is the maintainer's sign-off.

## Working rules

These bind every agent on every change.

- Run this repo's tests with the installed fastgate, `fastgate run`, because the program must serve its own repo first; § Commands says how. `ctl` sets up and checks the repo, owns worktrees, and shows release status; the installed `fastgate gate` checks a change and `fastgate merge` lands it. `fastgate` on `PATH` is the last release. Never put a build of this repo there, because a broken build would then judge itself.
- Keep settings in the ignored root `.env`, grouped by kind with two-line hash headers. Read `.env.template` for the contract.
- Measure each stage before and after, on a warm testbed, and record the numbers in its subtask.
- Pin every tool version from a live source, never from memory.
- Keep crates small, one job each. A crate joins the workspace in the stage that first needs it. When the code cannot be sure of an answer, return an error, because a wrong answer that looks right cannot be caught later. A check that could not run never reports a pass.
- Documentation points at code, never the reverse. A code comment never names a doc page, a plan, a tracker issue or a skill file, because those move and renumber and no test reads comments; write the rule into the comment instead. `ctl check` fails code that names a skill page or a tracker issue. `README.md` and `AGENTS.md` are the entry doors and may point anywhere.
- fastgate's code, schemas and skill (`fastgate/crates`, `fastgate/schemas`, `plugins/fastgate`) never name this repo's `ctl`, the project-setup template or that template's scripts, not even as an example, because fastgate must stand on its own in a project that has none of them; name the project's own command instead. Test files may name them. `ctl check` fails such a line.
- Every git worktree lives in a slot, `.worktrees/slot-<n>` in this repo, and nowhere else, because a slot reuses its warm builds and git ignores it. Pull the default branch in the main tree first, because `ctl worktree create <branch>` starts the branch from the main tree's HEAD. Create one with `ctl worktree create <branch>`, which prints the slot's path, not `git worktree add`, because only `ctl` puts a branch on a slot with its own ports. Free it with `ctl worktree remove <branch>` once the main tree has merged the branch, so the next worktree can take the slot. A free slot has no branch checked out, so never park a placeholder branch in one. Never move or delete a slot, because its fixed path keeps its builds valid. Run `fastgate run` and `fastgate gate` in your slot, never in the main checkout, because its builds are cold.
- Load the `fastgate` skill, `plugins/fastgate/skills/fastgate/`, before you write or fix a test, change what `fastgate gate` checks, or offer a review pass, because its references 13 to 17 hold the testing rules and this brief holds only this repo's choices. Load the `project-setup` skill for where things go and how they connect. Load the `project-release` skill before you add CI or a GitHub workflow, publish anything, or make or check a tag or a release, because what counts as a release and the registries' setup live there.
- Try a build of this repo only with a `FASTGATE_HOME` of its own, such as `FASTGATE_HOME=$(mktemp -d)`, because it would raise the format of the store in `~/.fastgate` that the installed fastgate uses, and would leave its trials in the history there. Remove with `fastgate projects remove` only projects you made yourself in this session; for any other, show the preview and ask.
- Run focused tests for what you change. Run the full ladder when the lead asks for it.
- A change that adds or changes a config key, a command, a flag or a behaviour users configure also updates the agent skill, `plugins/fastgate/skills/fastgate/`, in the same change: when to use it, a filled example and its traps. Raise the `version` of both plugin manifests past the one on `main` then, because the skill is how agents learn fastgate and a stale page teaches them a wrong config. The test `commands::skill_names` fails when a schema key or a top-level command is missing from the skill's references, but it checks names only, so the rest is on you.
- Leave `fastgate/VERSION` alone on a working branch, because only a release commit raises it. `fastgate merge <branch>` lands a branch on main: it merges main in, gates the merged tree and moves main, and sets no version. Merge only when the maintainer authorizes the merge.
- Land with plain `git merge --no-ff <branch>` instead when the branch was tested on a server, because the maintainer wants no build of this repo on the workstation, and `fastgate merge` gates there. Merge main into the branch first. On the server, run lint, typecheck, `ctl check` and the tests that the change reaches. After the merge, check that main's tree is the tested one: `git rev-parse main^{tree}` equals the branch's.
- Raise `OLDEST_CONFIG` in `fastgate/crates/project/workspace/src/config/load/versions.rs` to the release that stops reading an old config key or layout, in that change, because `fastgate check` names it as the oldest config that this fastgate reads. A config with an older `min-version`, or with none, is still read key by key, so give each key that goes an error or a warning that says what to write instead. Raise this repo's own `min-version` after the last `fastgate run` on the old release, because the old release stops on a newer one (FG2035).
- Keep this file to current facts: what to do, with its reason. Git holds the history, and the tracker holds plans and deferrals. `ctl check` fails a brief over 200 lines, all briefs over 32 KiB together, or a date in a brief.

## How to fix fastgate

These rules decide every trade-off in a change to fastgate. They come before how the change is built.

- Speed comes first: wall time, cache hits, disk writes and disk space. Push back on a design or a check that costs them, and say why, even when it was asked for.
- Spend effort where seconds are at stake first: a case where fastgate is seconds slower than the project's own command, a rerun that should have been a reuse, or a wait that grows with the number of worktrees. These come before any change that saves milliseconds, because they are most of a developer's waiting.
- Remove every inefficiency you find, however small. Do each piece of work once per run: ask git or a tool once and pass the answer on, read each file once, and wait for an event, never a fixed sleep or a poll loop. Never walk a whole tree or store when a count or a record would do. Work that grows with the project costs seconds on a large one.
- Do not build intricate machinery to trim a few milliseconds off a cost that is already small, because the complexity costs more than the time it saves. A fixed start-up cost under 100 ms per run is acceptable where the project's own command is already fast. This allows no inefficiency; it limits how much engineering a small, fixed cost deserves.
- fastgate is never slower than the project's own command by more than that start-up cost, and aims at ten times faster when nothing a test reads changed. A case that is seconds slower is a bug, not a trade-off.
- A run costs what changed, not the size of the project. An unchanged check answers from its stored pass without starting a build tool or reading every file in the checkout.
- Never a wrong pass on an ordinary edit. Keep a refusal, a reason to store no pass, only where a wrong pass would be common: an ordinary edit to code, config or data the tests read. Give a rare or unusual setup a warning that names it, not a refusal, because a refusal makes every project rerun to guard one setup.
- Before you add or widen a refusal, or add work to every run, time a "nothing changed" run and a small edit against the last release, on the project the change targets and two others, on a benchmark server. Record the numbers in the subtask, because two correct but broad refusals once made two projects rerun everything unseen.
- Make every fix general. Put it in the shared code so it covers every language. Put it in one language's crate only when the cause is that language's own tool, such as Cargo, `go list` or CMake, and then cover that language as a whole, because a fix shaped to one project misses the next one.
- Support a project only through fastgate's general features plus that project's own config and its existing commands. Never write a script for one project, here, in a benchmark or in a test copy, and never pin a number in a config to get past a fastgate bug. Fix fastgate instead, because a workaround hides the bug from every other project and later costs more than the fix: two config pins once made a private project's run three times slower than its own command.
- Never add a chain of if/else special cases. Find the general rule behind a symptom and fix that. Where a tool defines the rule, follow the tool's own definition, such as the code blocks rustdoc compiles, not a text pattern that happens to match.
- A refactor removes duplicate code and joins paths that do the same job, so the code is easy to change and hard to get wrong. Its speed gains come from removing inefficiency, not from clever engineering.

## Recorded choices

| Axis | Choice |
|---|---|
| Product | one CLI; no general backend service, frontend, desktop or mobile app, data engine or operator plane. The queue admits work across checkouts. An unchanged group of tests, lint, format or type check answers from its last pass. |
| App shape | the `<cli>` surface: a Cargo workspace at `fastgate/`, crates under `fastgate/crates/` |
| Development sign-in | none, no user accounts |
| Schema owner and migration style | none: the program's own SQLite store is owned by `fastgate-analytics` |
| Theme modes | none for a web frontend; the terminal view has nine colour themes, chosen with `fastgate tui theme <name>`, its Setup page or `fastgate setup` and saved as `theme` in `tui.toml` in fastgate's home, not in `fastgate.yaml`, so versions without the view never read it or warn |
| Protection tier | none, no public app |
| Gate ladder | `lint typecheck test check`, run by the installed `fastgate gate` from the files in `.fastgate/`; the program fixes the order |
| Optional pieces added | none |
| Package stage | published program: prebuilt binaries on GitHub Releases; `publish = false` for crates.io |
| CI and releases | `.github/workflows/release-fastgate.yml`, part `fastgate`: a version tag `v<x.y.z>` builds six systems, tries each file on its own kind of machine, runs every check beside them in read-only jobs through the tools themselves, never fastgate (`scripts/release/checks.sh`: rustfmt, Clippy, `cargo check` per target, `ctl check`, the `cargo test` shards and the tests with real tools) and the tests that only a Mac can run (`scripts/release/macos-tests.sh`), and, once they passed, publishes the OS groups whose files all passed; `v<x.y.z>-<name>` does the same and publishes nothing. A `v<x.y.z>` on a commit whose `v<x.y.z>-<name>` run passed whole builds and checks nothing again and publishes that run's files (`scripts/release/tested.sh`), so tag the release on the tested commit within the 7 days that GitHub keeps them. Nothing else starts a build. `install.sh` installs a release. `scripts/release/try-binary.sh` is the try |
| Versioned parts | `fastgate` from `fastgate/VERSION`. The CLI and libraries keep Cargo version `0.0.0`. Release builds embed the product version. Dev and test binaries look it up at runtime. A version raise keeps their bytes. |
| Licence | MIT: `LICENSE` at the root, `license` in the workspace |
| Docs home | `../fastgate-docs/`, its own unpublished repo beside this one: the agent-ks tracker, committed on its `main` |
| Sibling repos | none |
| Test runner | the installed fastgate: `fastgate run`, doctests included, with `.fastgate/fastgate.yaml` for the project's settings and one file per boundary, `.fastgate/boundaries/<name>.yaml`, with its paths, what it uses and its groups of tests. `fastgate gate` runs it as its test rung. The release workflow's shards run `cargo test --only` and `--skip` instead, through `scripts/release/checks.sh`. |
| Test boundaries | one boundary with one group of tests per crate group, with `engine` and `data` split where the two depend on each other, because boundaries cannot form a circle. The boundary `scripts` runs the Bun tests in `scripts/tests/` when `scripts/` or the release workflow changes. The boundary `live` runs the tests marked `#[ignore]` that start a real pytest, Vitest, Jest, Bun, TypeScript or .NET SDK, only when asked by name, through `scripts/release/live-tests.sh`, with the tools that `fastgate/live-tools/` pins. A test in `fastgate-workspace` fails when a `uses` line misses a Cargo dependency or no group names a crate. |
| Tools | `tools/ram-cache-emulator/` tries rules for builds in RAM in a second, without a compiler. Its README has the commands and limits. |
| Benchmarks | `scripts/bench/` runs on AWS servers tagged `project=fastgate`: one, or several side by side, each with a name. The lead starts them with the AWS CLI for now, and anyrig will later; `server-setup.sh` is their user data and `lab.sh` their commands. Private projects stay in the folder `BENCH_PRIVATE_DIR` names, never in this repo, because it may be published. |
| State machines | the explicit form is an enum with one move function; every allowed move goes through it, with a test for each move |
| Gate selection | fastgate's own: each boundary's `paths` and `uses`, and each check's `reads`. `repo-contract` reads every path, so every change runs the check rung. Skill templates and reference pages reach the app because its tests read them. `fastgate plan` shows what a change reaches. |

## Skeletons

Keep dependencies acyclic in `fastgate/crates/`. Start supervised child processes in `fastgate-exec` so the same backend owns capture and retirement; a plain helper such as `git` starts through `fastgate_base::launch`, which registers it with the same child register. Every start counts in `fastgate_base::started`, whose mark says whether an answer read earlier still holds, so start a program that only answers a question inside `asking`. A stop of the run then ends it at once. Use `fastgate-workspace` for config, project detection, selection and verified Git facts. Use `fastgate-store` for the home's layout and `fastgate-analytics` for persisted run records and timings. Keep the `status` document types in the `status` crate because the TUI reads them directly. Crates live in folder groups by job (`interface`, `engine`, `project`, `data`, `checks`, `lang`, `services`, `shared`), and a new crate goes in the group that matches its job.

`fastgate/crates/dependencies.toml` lists the workspace packages each crate may depend on, and `ctl check` fails on any edge it does not list and on any it lists that no crate has. Crates never re-export each other's items, because a re-export lets a third crate use an edge the file does not list; `ctl check` fails a `pub use` of another workspace crate.

`fastgate/crates/README.md` gives each crate's folder, package and job. Read it before you add a crate or move a job, and update its row in the same change.

The workspace sets edition 2024, `rust-version = "1.100"`, `unsafe_code = "forbid"`, `unreachable_pub` and clippy `all` as warnings, which the lint rung turns into errors. Every crate takes `[lints] workspace = true`. A dependency is declared once in `[workspace.dependencies]` and taken with `<name>.workspace = true`, so one version serves every crate.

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

No web frontend. The terminal view's palettes live in `fastgate/crates/interface/tui/src/theme/`: each theme names its colours once, falls back to 256 colours when `COLORTERM` does not say truecolor, and the `terminal` theme uses only the terminal's own 16. With `NO_COLOR` the view has no colour, and a sign or a word always says what a colour says. A value that could not be read is drawn as `unknown` in the dim colour, never as 0. The run view takes the same themes through `Theme::inline`, which also falls back to the terminal's own 16 colours when neither `COLORTERM` nor `TERM` claims more, and draws plain text in the terminal's own colour. The committed screens in `crates/interface/tui/tests/screens/` and `crates/interface/tui/tests/run-screens.txt` are the reference; to rewrite them after a deliberate change, run from `fastgate/`: `FASTGATE_WRITE_SCREENS=1 ../scripts/common/memory-scope.sh -- cargo test -p fastgate-tui`. fastgate passes no `FASTGATE_*` variable to a test, so `fastgate run` cannot do it, and `FASTGATE_WRITE_GOLDEN=1` needs Cargo in the same way.

## Exceptions to the standard layout

- This CLI has no Compose stack or local data core. The template's data-service and schema settings are empty. So the repo keeps no `data/` folder: `.env.template` declares no `DATA_DIR`, and `ctl check` checks that folder only when `DATA_SVCS` names a service.
- `ctl gate`, `ctl test` and `ctl merge` are deleted, with `scripts/gate/` but `_lock.sh`, `scripts/test/` and `scripts/release/merge.sh`: the installed `fastgate gate` checks a change and `fastgate merge` lands it, so where the template says green means a `ctl gate` run passed, here it means a `fastgate gate` run passed. Rustfmt and Clippy come by themselves for each Rust boundary. `.fastgate/languages/rust.yaml` adds one Clippy per target in `fastgate/rust-toolchain.toml` to the lint rung, so change the targets there and in the toolchain file together. `.fastgate/boundaries/tree.yaml` holds `ctl check` as `repo-contract` on the check rung. `merge` in `.fastgate/fastgate.yaml` has no version step. The release workflow runs the same checks through the tools, so fastgate never judges its own release.
- `checks` in `.fastgate/fastgate.yaml` sets `env` and `wrap` for every check, because Cargo hands its tests three things that fastgate does not: the `[env]` table of `.cargo/config.toml`, the pinned toolchain on `PATH`, and the umask 077 the old worker set. A test that makes the kernel kill a process for memory starts with `fastgate_exec::outside::reran()`, which reruns it outside the run, because fastgate cannot judge a check with such a kill in its slice.
- `scripts/common/memory-scope.sh` runs a raw command under a memory lid, `scripts/gate/_lock.sh` sized by `scripts/common/_test-settings.sh`. Any number of them run side by side: the template's lock, one heavy run per user, is gone, because it made builds wait while cores were idle. The scope marks its checkout as busy for `ctl worktree`, preserves dollar signs in command arguments and closes the mark's descriptor before running tools. From the Cargo workspace, run raw commands as `umask 077; ../scripts/common/memory-scope.sh -- cargo …`.
- `ctl worktree create` and `remove` differ from the template: they hold the slot's two run locks from the idle check until the branch has changed (`slot_hold` in `scripts/worktree/_busy.sh`), so no run reads half of each tree. Keep this when you sync the template, until the template has it too.
- The template's parts for things this repo lacks are deleted; copy them back from the template if one arrives. They are: the migrations step and the `apps/*/config.yaml` rules of `scripts/config/check.sh`; the data core and stack sections of `scripts/config/status.sh`; and the verbs `ctl dev`, `ctl stop` and `ctl ps`, with `scripts/dev/` and `scripts/config/_validate-env.sh`, because fastgate has no server to start. Leave all of them out when you sync the template. `ctl check` compares the files in `scripts/common/` with the template, so two of them keep parts nothing here uses: `_test-settings.sh` reads `TEST_DB_WORKERS`, and `_lib.sh` holds `health_table`, `list_configs`, `list_presets` and `or_none`.
- `scripts/bench/projects/configs/files/junit-merge.py` is a link to `scripts/bench/junit-merge.py`, so there is one copy. A push packs the file it names, with `tar --dereference`.
- fastgate is the repo's only app, so its Cargo workspace sits in `fastgate/` at the top level instead of `apps/fastgate/`. `scripts/release/versions.sh` reads `fastgate/VERSION`. `ctl check`, `ctl status` and `ctl setup` read `fastgate/` as well as `apps/`.
- `doc-pointer scripts/common/_container-logs.sh` keeps the copied helper's link to the template documentation, so the helper stays identical to the template.
- `scripts/config/check.sh` batches source size, doc pointer and platform fork checks through `scripts/config/_source-checks.sh`. Run the helper's fixtures with `fastgate run scripts` when changing those checks.
- `scripts/config/check.sh` checks the crate layering through `scripts/config/_crate-checks.sh`: it reads `cargo metadata --no-deps --offline` for the edges between workspace packages and greps each crate's `src/` for a `pub use` of another workspace crate.
- `scripts/config/check.sh` reports an informational line count for tracked and unignored Rust under `apps/`, `fastgate/`, `tools/` and `vendor/`. There is no Rust line cap. Neon reviews milestones for bloat.
- `plugins/fastgate/` is the agent skill's plugin, which ships with the program. § Working rules says when it changes.
- `fastgate/.cargo/config.toml` sets `FG_TEST_RUNTIME` to `fastgate/target/fixture-runtime` for every Cargo process in the workspace, so every test build, a focused or hand-run one included, takes scratch from a fixture folder and never the account's. It is committed, not in `.env`, because it must hold for every Cargo process. The same file leaves full text search and R-trees out of the bundled SQLite, because no query uses them, and sets the Wild linker, and `fastgate/rust-toolchain.toml` beside it pins Rust, so the app owns its whole toolchain. A value already in the environment wins. Only test builds read it: the process crate's own tests, or the `test-scratch` feature, which every crate that uses `fastgate-exec` turns on for its tests with a dev-dependency, as a test checks.

## Stack

| Area | Pick |
|---|---|
| Language | Rust 1.100.1 with clippy and rustfmt, pinned in `fastgate/rust-toolchain.toml` and `.mise.toml`. The toolchain file also lists the `aarch64-apple-darwin` and `x86_64-pc-windows-msvc` targets, which the lint rung checks. Wild 0.11.0 links x86_64 Linux dev and test builds faster. The stripped release profile uses the toolchain driver. `ctl setup` installs the linker pin. |
| Argument parser | clap 4.6.10 |
| Config readers | toml 1.2.3 (with spans), saphyr-parser and saphyr 0.4.1 (YAML 1.2, the config, with spans), jsonc-parser 0.34.0 in strict mode, serde 1.0.229, serde_json 1.0.154 |
| Globs | globset 0.4.22, one engine for rules and includes |
| Test reports | quick-xml 0.42.0, for the JUnit files runners write |
| JSON Schemas | schemars 1.2.3, generated from the config types |
| Test helpers | tempfile 3.27.0; regex 1.13.2, which checks the duration and name patterns against their checks; jsonschema 0.63.2, which checks sample documents against the committed schemas and the loader |
| Product Rust runner | Cargo builds and lists libtest harnesses for one process per case. Each native case has a process group under its target's allocation on Linux. One Cargo call over the target's packages runs the doctests, with fastgate standing in for `rustdoc` to say whose suite follows. |
| Config | `.env` from `.env.template` |
| Terminal view | ratatui 0.30.2 with crossterm 0.29 through its `crossterm_0_29` feature |
| Settings writer | toml_edit 0.25.21, which saves the view's theme in `tui.toml` and keeps the file's comments |
| Dev | mise, jq 1.8.2 and Go 1.27.5 for native runner fixtures |

Crates added beyond this list, with their reasons: `fastgate/README.md`, § Stack additions.

`fastgate/schemas/` holds the committed JSON Schemas. Each kind of config file has one, which `fastgate config schema` prints with the flag in brackets: `fastgate.schema.json` for the project's `fastgate.yaml` (no flag), `fastgate.boundary.schema.json` (`--boundary`), `fastgate.recipe.schema.json` (`--recipe`), `fastgate.resource.schema.json` (`--resource`), `fastgate.rules.schema.json` (`--rules`), `fastgate.skip.schema.json` (`--skip`), `fastgate.language-<name>.schema.json` for each language (`--language <name>`), `fastgate.home.schema.json` for the computer's `fastgate.yaml` (`--home`) and `fastgate.home-rust.schema.json` for its `languages/rust.yaml` (`--home --language rust`). The config types generate them, and a test compares each one. After a change to a key or its comment, write them again from `fastgate/` with `FASTGATE_WRITE_GOLDEN=1 cargo test --locked -p fastgate-workspace --lib -- the_committed_schemas`, and read the diff. The comment's `Normal:` sentence becomes the key's `default`, and `config explain` and `config show --effective` read from it which wider key a value comes from, so keep its form. `commands/` holds one schema per command's `--json` document, each `allOf` the shared `envelope.json`.

## Commands

`ctl --help` lists every verb, and `ctl <verb> --help` explains one. The list is not copied here, because a copy drifts from the router.

| To | Run in your slot |
|---|---|
| run one test | `fastgate run <boundary> --filter <part of its name>`, such as `fastgate run tui --filter theme::` |
| run several tests | one run with the flag repeated, `fastgate run cli --filter fmt --filter runners::go::`, never one run per text, because each run pays its own start and queue wait |
| run everything your edits reach | `fastgate run`: a check whose inputs did not change answers from its last pass |
| see why a check runs or reuses | `fastgate why <check>` |
| read the last failure | `fastgate last --failed` |
| run every test again | `fastgate run --no-cache` |
| run the tests that start a real pytest, Vitest and the like | `fastgate run live-tests`, after a change of a runner, a reporter or their tests |
| check the uncommitted change | `fastgate gate`; `--delta main` for the branch's commits, `--all` when the lead asks for the whole ladder |
| land a branch | `fastgate merge <branch>`, or `git merge --no-ff <branch>` when it was tested on a server (§ Working rules), only when the maintainer authorizes the merge |

A pass counts the settings in the shared `.fastgate/` files before their commit too. Commit edits to `.fastignore` before timing reuse, because uncommitted ignore rules still hold it back.

`fastgate gate`'s lint rung runs rustfmt and Clippy for the host, plus Clippy for each cross target. Those Clippy runs also answer typecheck. The test rung runs the tests the change reaches. The check rung runs `fastgate check` and `ctl check`: the repository layout, environment contract and source checks. Exit 3 means a check could not run, and it is never green.

The TESTING section of `.env` sets the cores, the compiler jobs and the memory budget of a raw command under `memory-scope.sh`. fastgate takes its share from its own queue. The RUST section sets the debug info of the dev and test builds `memory-scope.sh` starts. Keep it empty, so a cargo you run yourself builds the same way. Leave incremental compilation on for workspace crates so small edits build quickly. The workspace disables it for dependencies because their inputs rarely change and their incremental state adds writes to a fresh build. Never export one `CARGO_TARGET_DIR` for every checkout, because the checkouts then wait on one build lock and rebuild each other's crates.

Get the maintainer's approval before adding a check to another rung. A project verb is a `scripts/<group>/<name>.sh` worker plus a `run` line and a help row in `ctl`, so `ctl --help` shows it.

## Review passes

A review pass is a check by a second party, a person or another model, on a frozen state. A pass runs on approval, because it spends a second party's time. `every round` means run it at that cadence without asking. `on request` means wait for a yes each time. When a pass's moment comes, offer it in one line with its reason. The moments are in the `fastgate` skill, `references/16_review.md`.

| Pass | Runs through | Standing rule |
|---|---|---|
| Adversarial review | A second model in its own shell, for example Codex | `on request` |
| The audit | The `project-setup` skill, audit mode | `on request` |
| Security review | not yet | `on request` |
| Instruction review | The `instruction-writing` skill's rubric | `on request` |

## Deciding alone

- Decide and keep going: names, crate layout, wording, test names, the order of steps.
- Mark a subtask `done`, not `review`, once its work is on `main` and its checks passed, and write the commit and version in it, because the maintainer gave agents that sign-off.
- Decide and record in the subtask that owns it: a structural or default choice, with its reason. A choice about the repo's shape also goes here, under its section, because an unrecorded choice reads as drift at the next audit.
- Ask the maintainer: anything that publishes, a change to how another project works outside the testbed, a change of scope, and a change to a recorded choice above.

## Escalation

For any structural decision this brief does not cover, or when a rule here looks wrong, load the `project-setup` skill and follow it. Do not improvise a pattern inline, because a pattern with no home cannot be found by the next agent.
