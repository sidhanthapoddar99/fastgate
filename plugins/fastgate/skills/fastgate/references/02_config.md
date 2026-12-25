# Write and adapt the config

`fastgate.toml` holds the settings of the whole project. Each boundary has a file of its own, `.fastgate/boundaries/<name>.toml`: its paths, the other boundaries it uses, the settings its targets share, and the targets that test it. Every test target and check unit tests exactly one boundary. Start with `fastgate init`. See `05_setup.md` for the survey and verification steps and `SKILL.md` § Before you act for complete templates.

`fastgate config explain <key>` gives any key's meaning, type and default. Look there for a key this page does not list.

## Contents

- Time limits
- Where the config lives, and which version a key needs
- The project's `.fastgate/` folder, and which file takes which key
- A project with the older layout
- Skip one case until a day
- Known vulnerabilities
- Boundaries, filters and warnings
- Targets
- Preparation steps
- Selection: from changed paths to targets, rules and groups
- Lint, format and typecheck units
- Rust targets, with test databases
- TypeScript, Python and Go settings
- `fastgate check`
- `fastgate init`
- Other sections
- The variables a test sees

## Time limits

| Limit | Default | Past it | Change it with |
|---|---|---|---|
| one test case | `30s` | the case fails with FG6011, exit 1. The runner stops it at three times the limit | `budget` on the target, or `[test] budget` for all |
| one test case in a target with `tier = "heavy"` | none, so you must set it (FG6003) | the same | `budget` on the target |
| a plain `command` target, without `junit` or `per-file`, and a `parts` target | none | with a `budget`, the same as one case | `budget` on the target |
| a whole target, with its wait in the queue | `60m` | the target stops with exit 3, because it has no result | `timeout` on the target |

- Every built-in test runner reports cases, and so does a `command` target with `per-file` or `junit = true`.
- The `timeout` of a Rust target runs while any of its cases runs, and its short cases can then wait for longer ones of the run's other targets, so give a target that comes near its limit a longer `timeout`.
- A language can have its own case limit: `[rust.test] budget`, `[go.test] budget`, `[python.test] budget`, and `[typescript.test] budget` for Vitest, Jest and Bun. It beats `[test] budget`.
- Write a time as whole numbers with `h`, `m`, `s` and `ms`, largest first, such as `1m30s`.
- Tell the user when you raise a limit, because a slow case fails on purpose.

## Where the config lives

`fastgate.toml` sits at the project root. fastgate finds it by walking up from the current folder to the checkout root. Boundary globs and target `reads` start at the project root. Commands that select, run or explain a project need this file. Machine administration, help, schema output and `init` work anywhere. A named `--config` still needs a sibling `fastgate.toml` (FG2043, exit 2).

Values come in layers. A later one wins:

1. built-in defaults;
2. the global config, `fastgate.toml` in fastgate's home, for one machine;
3. the project file, its `[general] include` files, `.fastgate/boundaries/*.toml`, `.fastgate/skip.toml` and the project’s `.fastignore` files,
4. `fastgate.extra.json` beside it, for options a tool writes;
5. `fastgate.local.toml` beside it and `.fastgate/local/*.toml`, for one person's settings in one checkout. Let Git ignore them, else FG2026 warns. Two of these files that set one key are an error (FG2019);
6. `FASTGATE_*` variables, such as `FASTGATE_BUDGET`;
7. flags, such as `--budget 5s`, `--tier heavy` (the same as `--set general.tier=heavy`) and `--set <key>=<value>`. `--set` takes warning switches, the tier, budgets, `parallel` and Rust build settings, and `budget`, `parallel` and `timeout` of an existing target, as in `--set target.api.budget=5s`. Of the machine's settings it takes only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor`, which change the reserve for that one command and no pass key (`06_queue-and-status.md` § Limits for one project or target). It refuses any other key with FG2038.

When several tables set the same option, such as `parallel` or `budget`:

1. A key in `[target.<name>]` beats its boundary. A boundary's own key beats the general tables. A target can replace an inherited list with an empty list when the setting allows it.
2. Among general tables, the higher layer wins, even through a wider table. `[test] parallel` in `fastgate.local.toml` beats `[rust.test] parallel` in `fastgate.toml`.
3. Within one file, the narrowest table wins: `[test]`, then `[rust]`, then `[rust.test]`.

| To see | Run |
|---|---|
| every value set, with its file and line | `fastgate config show` |
| which file won a setting for one target, and what lost | `fastgate config explain <target> <key>` |
| the JSON Schema of `fastgate.toml`, of a boundary's file, of an included file or `fastgate.extra.json`, of the global file | `fastgate config schema`, `fastgate config schema --boundary`, `--fragment`, `--global` |

The live view's Settings section shows the same layers on screen, and a person can change a setting there: In force (every value with its source), Global (General, Test, Resources, Storage, from 0.7.1 the projects of this machine and their removal, Remote, Experimental and one page per language), Project, Project local, Export (one scrubbed zip of the logs, records and settings, as `fastgate export` writes; `references/11_report.md`) and Integrations. Every row of Global shows fastgate's recommended option, which is its default, or says that the project decides; `d` takes it for the row, and `D` takes all of them after a list of what would change. The Project pages list the boundaries, targets and rules, and open each config file read-only. Use the commands above when you work as an agent, because their output can be read and checked; the live view is for the user.

### Which version a key needs

`min-version` under `[general]` names the release the config was written for. It is checked in both directions before any other key:

- An older fastgate stops with FG2035 and exit 2 and names the version to install, instead of failing on a key it does not know.
- Each release reads the configs written for itself and for releases back to the oldest it still reads unchanged. fastgate 0.7.0 reads configs from 0.4.2 on. A config written for an older release stops with FG2060 and exit 2: `this config was written for fastgate 0.4.1; fastgate 0.7.0 reads configs from 0.4.2 on; run fastgate config migrate`. Migrate converts the config and raises `min-version`, even when nothing else changes. Commit what it writes.
- A config with no `min-version` is read key by key: a key a release no longer reads gives its own error, such as FG2057.

`fastgate check` shows all three: `config written for fastgate 0.4.2; this is fastgate 0.7.0, which reads configs from 0.4.2 on`, and `versions` in its JSON.

Set `min-version` to the newest release whose keys the config uses and that you tested, and never below the oldest config the fastgate you run reads. A `min-version` above the running version stops even `fastgate check`, so raise it only with the key that needs it.

| Version | What it adds |
|---|---|
| 0.9.1 | `[cache] run-graph = "decide"` in the global config |
| 0.8.1 | `[cache] run-graph` in the global config |
| 0.6.2 | `[reserve] idle-cores` and `priority` in the global config |
| 0.5.2 | `[vulnerabilities]` and `[[vulnerabilities.accept]]`; `memory` in a resource file |
| 0.5.1 | `copies: { min, max }` in a resource file |
| 0.5.0 | `resources` on a boundary or a target, and the files in `.fastgate/resources/`; `[resources] container-memory` in the global config |
| 0.4.4 | the placeholder `{container}` in a `[database.<name>]` table |
| 0.4.3 | `[gate.without-paths]`; `connections-per-case`; one Clippy lint unit that also covers the gate's typecheck rung |

A key that is not in the table needs only 0.4.2, the oldest `min-version` that fastgate reads. A key of the global config needs no `min-version`, because an older fastgate drops one it does not know there, with a warning (FG2010). `fastgate config explain <key>` describes a key as the installed version knows it.

## The project's `.fastgate/` folder

`fastgate init` makes the folder. Its files join without an `include`.

| Path | Holds | Git |
|---|---|---|
| `.fastgate/boundaries/<name>.toml` | one boundary and the targets that test it. The file's name is the boundary's name | keeps it |
| `.fastgate/resources/**/*.yaml` | one test resource per file, except under `scripts/` (`18_resources.md`) | keeps it |
| `.fastgate/resources/scripts/**` | helper files counted by every resource | keeps it |
| `.fastgate/skip.toml` | the skip list and nothing else (FG2018) | keeps it |
| `.fastgate/reads.toml` | inputs of single packages and test files (`04_reuse.md` § The reads table) | keeps it |
| `.fastgate/local/*.toml` | one person's own targets and settings | ignores it, by the line `local/` in `.fastgate/.gitignore` |
| `.fastgate/scripts/` | the project's own scripts; fastgate does nothing with them | keeps it |

- Keep `fastgate.toml`, each boundary, each resource file and each `.fastignore` in Git. Leave `.fastgate/local/` ignored. If a Git rule such as `.*` hides a shared file, run `git check-ignore -v -- path/to/file` to find the rule. Remove that rule or use `git add -f -- path/to/file` and commit the file. Once Git tracks it, it applies even if an ignore pattern still matches.
- FG2059 warns when Git ignores a known project config path. One `git check-ignore` call checks the root config, boundary files and paths fastgate already sees. Fastgate never searches ignored trees for hidden files. An untracked `.fastignore` hidden by Git is inactive and can go unnoticed.
- Boundaries and targets go only in `.fastgate/boundaries/`. fastgate does not start when one stands in `fastgate.toml` or in a file that it includes (FG2057).
- A target is `default` unless it says otherwise. Give a slow suite `selection = "opt-in"`, so that a plain run leaves it out. It then runs by name, through its boundary or with `fastgate run --all`. `fastgate plan` names the opt-in targets it leaves out.
- A local file may change a boundary or a target with `[boundary.<name>]` and `[target.<name>]`. It may also define a target of one person's own, which names its `boundary` and is opt-in.
- fastgate's results, builds and logs never go here. They go to its home, `~/.fastgate`. A `.fastgate` folder that is that home is never read as a project's folder, so a project whose root is the home's parent folder cannot have boundaries. Keep it in a folder of its own.

### Test resources

A resource file, `.fastgate/resources/**/*.yaml`, describes one thing a test needs outside the checkout, such as a container, a Compose stack, a database or a local server, as plain commands that fastgate runs around the test. A boundary or a target names it in `resources`. Use `command`, including `per-file`, native `rust` cases or `pytest` with `split = false`. `18_resources.md` holds the keys, the lifecycle, the recipes for Docker, Compose and PostgreSQL, and the traps. Open it before you write one.

A `[database.<name>]` table keeps working. Leave a project's existing table as it is (§ A fresh database for each case), and describe a new database as a resource file.

### Which file takes which key

A key in the wrong file stops the load and names the file it belongs in, because a setting that silently does nothing would look applied.

| Key | `fastgate.toml` | included files, `fastgate.extra.json` | `fastgate.local.toml`, `.fastgate/local/*.toml` | a boundary's file | the global config |
|---|---|---|---|---|---|
| `[general] min-version`, `id`, `include` | yes | no | no | no | no |
| `[general] tier`, `show-insights` | yes | yes | yes | no | yes |
| `[boundaries]` | yes | yes | yes | no | no |
| `config-dir` | yes | no | `fastgate.local.toml` only | no | no |
| `all-targets`, `no-deps` under `[rust]`, `[rust.lint]`, `[rust.typecheck]` | yes | included files only | no (FG2018) | no | no |
| `[gate.without-paths]` | yes | included files only (FG2018 in `fastgate.extra.json`) | no (FG2018) | no (FG2053) | no |
| `[vulnerabilities]` `fail-on`, `exclude`, `development`, `accept` | yes | included files only (FG2018 in `fastgate.extra.json`) | no (FG2018) | no (FG2053) | no (FG2018) |
| `[vulnerabilities]` `enabled`, `refresh-days`, `npm-malware` | no (FG2018) | no | no | no | yes |
| boundaries and targets | no (FG2057) | no (FG2057) | changes to them, and one person's opt-in targets | yes | no |
| `[step]`, `[database]`, `[[rule]]`, `[group]`, `[external]`, `[merge]`, `[gate]`, `[selection]`, `[warnings]`, `[cache]`, `[beta]` | yes | yes | yes | no (FG2053) | no, except the `[cache]` keys below |
| `[ram]`, `[db]`, `[resources]`, `[reserve]`, `[general] check-updates`, `[cache] run-graph`, `[retention] max-trace-bytes`, `history-days`, `cache-days`, `old-builds-after-days`, `old-builds-keep`, `listed-runs` | no (FG2018; FG2038 for `[reserve]`) | no | no | no | yes |
| `[cache] reuse`, `env-mode`, `pass-env`, `strip-session-env`, `[log]`, `[retention] max-pass-bytes`, `[test]`, `[lint]`, `[format]`, `[typecheck]` and the language tables such as `[rust.test]` | yes | yes | yes | no | yes, as the machine's default, which a project's own value beats |

- Put project exclusions in `.fastignore` files. A root `ignore` key is an error (FG2057).
- The global config is lenient: an unknown or misspelled key there is dropped with a warning (FG2010), because every installed version reads the one file. A project file stays strict, so a typo there stops the load.
- `.fastgate/skip.toml` holds `[[skip]]` and nothing else (FG2018).

## A project with the older layout

FG2057 stops a project that still has `.fastgate/.fastignore`, `[cache] exclude` or `include-ignored`, or boundaries and targets in `fastgate.toml`, in `.fastgate/boundaries/<name>/settings` or in `.fastgate/targets/`. FG2060 stops one whose `min-version` is older than fastgate still reads.

1. Run `fastgate config migrate --dry-run` and inspect the diff. Check bare names against tracked fixtures at every depth.
2. Run `fastgate config migrate`. It moves `.fastgate/.fastignore` to the project root, keeping comments and order. The former `[cache] exclude` names become literal lines. Project `[cache] include-ignored` entries become `!` lines. Where needed, the conversion reopens parent folders while keeping siblings excluded. The comments on the two `[cache]` keys leave `fastgate.toml` with them, and a `[cache]` table they leave empty goes too, with the comment above it: write a note worth keeping into `.fastignore` as a `#` line.
3. Check the targets’ `reads`. They now include each target’s effective `include-ignored` list, including boundary defaults and explicit empty overrides. Boundary `ignore` stays local. The old keys cannot be used alongside the new files.
4. Run `fastgate check` and `fastgate config migrate --check`. `fastgate check` reads the working tree, so a moved file counts as gone before you stage its removal. Commit the TOML files, the rule files and removal of the old files together.

- A target of the old `.fastgate/targets/` was opt-in without saying so. It gets `selection = "opt-in"`.
- Migration sets `[general] min-version` to the version that converted the project, so every machine and CI job then needs that release or a newer one.
- The command refuses, and names the reason, when a new file is there with other contents, when a target names no boundary, or when an include lies outside the project. Fix that and run it again.
- Each other branch and worktree converts when it merges or rebases onto the commit. Update the fastgate of everyone who works on the project first.

## Skip one case until a day

Use `[[skip]]` when one test cannot pass for now and the rest must stay useful. Ask the user first, because a skipped case proves nothing.

```toml
# .fastgate/skip.toml
[[skip]]
case = "tests/test_pay.py test_refund"   # the whole ID, as fastgate prints it
target = "py"                            # optional when the project has one test target
reason = "the bank's sandbox is down"
until = 2027-03-01                       # it runs again from this day
owner = "payments"                       # optional
```

- The case does not start. Each run of the target says `skip list: py left out …` with the reason and the day, and counts it as skipped. In JSON it is in the target's `skip_list`.
- The day begins at 00:00 UTC on every machine. From then on the case runs, and FG2042 warns until you remove the entry.
- `--case` with its ID runs the case, because someone asked for it.
- A pass stored with a skip answers no run after the entry is gone or over.
- FG6039 warns when a full run finds no case of that ID, such as after a rename. The target stores no pass until you fix the entry.
- `rust`, `pytest`, `cmake` and `command` with `per-file` can leave out exactly one case. With any other runner, and for a Rust doctest, the entry is an error (FG2041), because their patterns could hide another test too. Skip the case in the test's own code there. Under pytest-xdist the run stops.
- In CMake, a test that sets up a fixture for others, or that shares its name with another, cannot be skipped. The run then stops with exit 3.

## Known vulnerabilities

fastgate checks every project's lockfiles without any setting, and a run and a gate end with one line when there is something to say (`03_commands.md` § `fastgate vulnerabilities`). Set this section when a finding must stop the gate.

```toml
# fastgate.toml
[vulnerabilities]
fail-on = "high"                         # low, medium, high or critical; "none", the default, only warns
exclude = ["examples/**"]                # lockfiles, and manifests without a lockfile, to leave out
development = false                      # a finding that only development needs never makes the gate red

[[vulnerabilities.accept]]
id = "GHSA-xvch-5gv4-984h"               # any ID of the finding, such as its CVE number
package = "minimist"                     # optional: without it, every package the advisory names
reason = "only the build script reads it, with our own arguments"
until = 2027-03-01                       # it counts again from this day
```

- With `fail-on`, a gate exits 1 for a finding as bad or worse, also when every check answered from its last pass. `fastgate run`, and a gate of tests alone, keep their own exit and only show the line.
- With `fail-on`, a gate also exits 3 for anything that could not be checked: a list never read on this machine, a lockfile that cannot be read, a manifest without a lockfile, or a finding without a severity. Each has a way out: a refresh, a commit, `exclude`, or `accept`.
- A CI machine is new each time and never reads a list by itself, so its first gate exits 3 until a step before it runs `fastgate vulnerabilities refresh` (`09_wiring.md` § In CI).
- Ask the user before you accept a finding or widen `exclude`, because both hide a risk that is theirs. An accepted finding stays in the output with its reason and its day. Without a reason or a day it is an error.
- `development = false` trusts the lockfile. Cargo, Go, NuGet, yarn and `requirements.txt` do not say what only development needs, so there every finding counts.
- No personal file sets these keys, so everybody's gate gives the same answer.

To make a project's gate stop at findings, take these steps in this order, because the gate exits 3 while anything is unknown:

1. Run `fastgate vulnerabilities refresh`, then `fastgate vulnerabilities`. Read every finding and every line under "Not known".
2. Raise the packages that have a fix, and run the project's tests. Commit the lockfile that a manifest misses, or list the manifest in `exclude` when nothing there is installed.
3. For each finding that stays, ask the user whether to accept it, and until when.
4. Add `fail-on`, set `min-version = "0.5.2"` under `[general]`, and run `fastgate vulnerabilities` again. It must exit 0.
5. Add the refresh to CI before the gate, and keep the lists between jobs (`09_wiring.md` § In CI). Update every CI runner and machine to 0.5.2 first, because an older fastgate stops at the new section.
6. Remove the project's own `cargo audit`, `npm audit`, `bun audit` or `pip-audit` unit, because it asks the same lists and sends the package names out. `13_static-checks.md` § Known vulnerabilities says when to keep a scanner.

The machine's owner sets how the lists are kept, in the global config:

```toml
# fastgate.toml in fastgate's home
[vulnerabilities]
enabled = true          # false checks nothing here, so a project with `fail-on` cannot pass its gate on this machine
refresh-days = 1        # 0 to 30; 0 never reads by itself, for a machine without a network
npm-malware = false     # true keeps npm's history of malicious packages too, about 220,000 records
```

## Boundaries, filters and warnings

Use project-relative globs with `/` separators. A single `*` stays inside one folder. Write `**` as a whole component to span folders. Give each boundary a name of its own across boundaries, groups and targets, so that `fastgate run frontend` has one meaning. Unknown dependencies, dependency cycles, empty path lists and missing assignments are errors.

```toml
# fastgate.toml
include = ["apps/web/docs/spec.md"]  # This page is a test fixture. A root key goes before the first table.

[boundaries]                         # Settings every boundary inherits. No paths here.
docs = "exclude"

[warnings]
project-dir-check = true
outside-boundaries = true
other-boundary = true
unowned-code = true
tracked-ignored = true
force-include = true
ignored-read = true
unwatched-folder = true
runtime-watch = true
```

```toml
# .fastgate/boundaries/shared.toml
paths = [
    "packages/ui/**",
    "bun.lock",
]
```

```toml
# .fastgate/boundaries/frontend.toml
paths = [
    "apps/web/**",
    "apps/admin/**",
    "schema/**",
]
uses = ["shared"]
ignore = ["apps/web/screenshots/**"]
include = ["apps/admin/dist/fixture.json"]
runner = "vitest"
test-paths = ["src"]                 # Runner paths, relative to each target's cwd.
budget = "30s"

[target.web]
cwd = "apps/web"
reads = ["fixtures/rates.json"]      # An input outside the boundary.

[target.admin]
cwd = "apps/admin"
budget = "1m"
```

```toml
# .fastgate/boundaries/server.toml
paths = [
    "services/api/**",
    "schema/**",
]

[target.api]
runner = "go"
cwd = "services/api"
```

In a boundary's file, the boundary's own keys come first and its targets after them, because TOML gives every key below a `[target.<name>]` header to that target. A target there has no `boundary` key, because the file's name already says it. fastgate does not start (FG2053) when the file holds one, when two files define one target, when the file holds a setting of the whole project such as `[cache]` or `[step.<name>]`, or when `.fastgate/boundaries/` holds anything that is not `<name>.toml`.

- Name the file after the code it owns, not after a target in it. A boundary may not share its name with a target or a group (FG2047), so `crates.toml` may hold `[target.rust]`, but `rust.toml` may not.
- Every key at the top of the file except `paths`, `uses`, `ignore`, `include` and `docs` is copied into each target of the file. A lint or typecheck unit refuses `env`, `wrap`, `needs`, `budget`, `parallel`, `features` and `packages` (FG6002), so a unit cannot sit in a file whose top sets one of them. Set those keys on the test targets themselves, or keep the units in a boundary file of their own.
- Some top-level names mean the boundary's own key here, not the project table of that name. `test` is the Rust list of tests to build, so a `[test]` table with `budget` stops the load (FG2011); write `budget = "1m"` at the top instead. `selection = "opt-in"` makes every target of the file opt-in, which suits a boundary of slow suites. `database = "<name>"` gives every target of the file that database.

An edit under `schema/` reaches both boundaries. Both count it for reuse. An edit under `packages/ui/` reaches the frontend because it uses `shared`. This dependency works in one direction and follows further `uses` links. A shared boundary can have no test target of its own.

The boundary's `paths` determine ownership. Its `test-paths` supplies the target's runner setting `paths`. Put any other shared runner settings directly on the boundary. Keep runner-specific options on individual targets when members use different tools.

### Settings for every boundary

`[boundaries]` in `fastgate.toml` holds the settings every boundary inherits. It names no paths: a `paths` key there is an error (FG2047), because paths belong to one named boundary. A boundary's own setting wins over the one in `[boundaries]`.

| Key | Values |
|---|---|
| `docs` | `"exclude"` leaves documentation out of the boundary's inputs; `"include"` counts it. Without the key anywhere, docs are excluded. `fastgate init` writes `docs = "exclude"` so a reader sees it. Any other value is an error (FG2013) |

### Paths every boundary leaves out

Put a `.fastignore` beside `fastgate.toml` or in a project subfolder. Each file uses Git ignore syntax relative to its own folder. Keep these files out of `.fastgate/` and all its subfolders.

```gitignore
# .fastignore at the project root
/logs/
*.scratch
/services/api/recorded/*
!/services/api/recorded/schema.json
```

- `/logs/` skips the root folder only. A bare `logs` also hides `bench-data/logs/`. A trailing slash selects directories. A slash within a pattern anchors it at the rule file’s folder. `*` stays within one component, `**` can cross folders, and `?` and `[...]` match one character.
- The last matching line wins. A deeper file takes precedence for its subtree. Start a comment with `#`. Escape a literal leading `#` or `!` with a backslash.
- A winning `!` restores a path, including a built-in skip such as `!/target/fixture.json`. Git cannot reach a child of an explicitly excluded parent. The example excludes the contents of `recorded` so its parent remains open. If a prior line skips the directory itself, put `!/services/api/recorded/` before those last two lines. A rule file inside an excluded folder cannot reopen it.
- A `!` line widens selection only when it keeps a file that Git ignores, because Git never shows an edit to that file. Then every target whose boundaries, rules or `reads` can hold the line's literal start, such as `services/api/recorded` above, is looked up on every change set. A line that starts with a wildcard, such as `!*.gen`, or has no `/`, starts at its rule file's folder, so it widens selection for every target there. A `!` line that keeps only tracked files, such as `!/logs/.gitignore` after `/logs/*` with `logs/*` in `.gitignore`, widens nothing. `fastgate plan` names the file and line, such as `.fastignore:4`, with the reason `ignored-declared`. To keep the lookup narrow, anchor the line at the folder that holds the file.
- A target's `reads` or `rewrites` take back a Git-ignored path that a line leaves out only when they name it. For a line `/logs/`, `logs/**`, `logs/run.txt` and `**/logs/*.txt` count what they match, and `**`, `*.md` or `log*/**` take back nothing there. To count one file that a line such as `*.scratch` names, write the whole path or a `!` line. A file that Git lists still counts for every read that covers it.
- These rules cover tracked and untracked paths in every boundary. Review them against test data and build inputs. A project exclusion also hides the path from the read audit, so that audit cannot verify the exclusion. Only a program that Cargo left in an excluded build folder, such as `target/debug/app` under a line `/target/`, is still named when a test opens it and nothing counts it. FG2054 identifies an unreadable rule file or invalid line.
- Commit each rule file. A change to the set of files or their contents changes the project configuration. An untracked file hidden by Git has no effect. See FG2059 above.

### What counts inside a boundary

- Tracking normally makes a file count even in a built-in output folder. An edit to tracked `vendor/lib.js` or `tools/bin/run.sh` can select the boundary’s targets.
- For a file Git does not track, fastgate skips dependency folders such as `node_modules`, `vendor`, `.venv` and `Pods`, build outputs such as `target`, `build`, `dist`, `.next`, `cmake-build-*` and .NET `bin` and `obj`, and tool caches, reports, logs and editor files. Rust's `src/bin` stays in scope. Installed dependencies and built programs can still count through package records and build inputs.
- While `docs = "exclude"`, the default, Markdown, `docs/`, README, LICENSE and CHANGELOG are skipped even when Git tracks them. If a test reads one, name it in `include` or the target's `reads` so an edit can select that test; `exclude` never hides a doc that `include` names. `fastgate check --reads <target>` lists the ones it reads (§ `fastgate check`).
- A file that a Rust or CMake build read counts for the target that compiled it, also when it is a doc, lies in no boundary or belongs to a boundary the target does not use: `include_str!("prompt.md")` is the common case. fastgate remembers it from the last build in any worktree of the project, and `--changed` and `--delta` then select the target for an edit. A machine that never built the target remembers nothing. So when a run or `fastgate check` warns with FG2063, add the file to `reads`: `reads = ["src/prompt.md"]`.
- `docs = "include"` treats documentation like other files. The project rules and the boundary’s own filters still apply.
- A boundary’s `ignore`, `include` and `paths` are lists of project-relative globs. Put `!` entries after plain entries. The root `include` in `fastgate.toml` takes plain entries only. An include can restore a path in the boundary’s scope. It cannot extend ownership. For one target’s extra inputs, use `reads`.
- A `!` in `.fastignore` leaves the boundary’s own `ignore` in force. Use boundary filters when one suite skips a file and another suite uses it.
- Check overlapping boundaries independently. A file ignored by one can still count for the other. Keep include globs narrow so fastgate can skip the rest of an ignored tree.
- `[general] include` loads other configuration files. It has no effect on input filtering. Review and commit the project declarations before expecting reuse (`04_reuse.md` § What counts as a change).

### Warning switches

All nine switches default to `true`. Set an individual switch to `false` only after checking the indicated files. For one command, use a flag such as `--set warnings.tracked-ignored=false`.

| Key | What to check |
|---|---|
| `project-dir-check` | The master switch for the next two warnings. Starting at the project root skips both |
| `outside-boundaries` | FG2044 means the starting folder lies outside all boundary paths |
| `other-boundary` | FG2045 means the run selects only other boundaries |
| `unowned-code` | FG2046 names tracked source files outside all boundaries. Check for missing paths |
| `tracked-ignored` | FG2049 flags tracked docs that the built-in list skips. Check whether a test reads one |
| `force-include` | FG2050 identifies inputs that an include restores from the built-in list |
| `ignored-read` | FG2048 names ignored files a test opened whose content joined the pass. Silencing it leaves the checks in place |
| `unwatched-folder` | FG2051 says once per run what ignored files could not be watched. Name the files tests read in `reads` |
| `runtime-watch` | FG2052 explains the reliance on committed declarations on macOS and Windows. It appears on the first reuse in a checkout, in `check` and in `why` for a cached target |

## Targets

A target is `[target.<name>]` in the file of the boundary it tests. Its `runner` says how it runs.

| `runner` | Runs | Keys you usually set |
|---|---|---|
| `rust` | Cargo tests, each case judged on its own | `packages` (as `cargo test -p` takes them), `manifest` (default `Cargo.toml`), `features`, `filter` (case name substring), `case-prefixes` (whole modules, § Whole modules), `run-ignored`, `database`, `case-wrap` (a command before each case), `data-readers` (§ Which packages a changed data file runs) |
| `go` | `go test`, each top-level test, example and fuzz target judged on its own | `packages` (default `["./..."]`), `cwd`, `trimpath` |
| `pytest` | the project's own pytest, in groups of test files side by side. Each group keeps the project's own order, also in a run over a change, because a failure counts at once only when the files that ran before its file did so in the last pass too. The first run knows no times, so when a group has ended, a new process takes files that still wait in another | `cwd`, `paths` (default: what pytest collects), `args`, `executable` (default: the project's environment, then the active one), `split = false` for one process, `database` with `worker-urls-env` for a PostgreSQL server per xdist worker (§ A PostgreSQL server for each pytest-xdist worker) |
| `cmake` | a CMake project's CTest tests, built in a folder of fastgate's own | `source` (the folder of the top `CMakeLists.txt`), `preset`, `profile` (the build type), `configure` (words for the configure call), `share-compiles = false` (no store of shared objects), `args` (words for CTest, such as `["-LE", "slow"]`) |
| `vitest`, `jest`, `bun` | the project's own installed tool, once. In a run over a change, Vitest and Jest start the files that import the changed code first, after those that failed last time, unless the project names its own sequencer; every file still runs | `cwd`, `paths` (files or folders, default all), `args`, `threads`, `isolate`, `test-files` and `bunfig` (Bun), `runtime` (Vitest), `launcher` (words before the tool, or the project's own test command when it ends in `{args}`) |
| `dotnet` | `dotnet test`, once over one solution or project | `project-file` (default: the only one in `cwd`), `profile` (the configuration), `args`, `parallel`, `cwd` |
| `command` | one command, or one per test file | `command` or `per-file`, `junit`, `cwd`, `env`, `parallel` |
| `parts` | named opt-in targets in a fixed order, as one target. A change that leads to a part selects this target too. Name each file at the part that reads it, in its boundary, `reads`, rules or step inputs: then a change reruns only the parts that name it. A file that only this target names reruns every part | `parts` |
| `ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`, `mypy`, `ty`, `tsc` | a lint, format or typecheck unit | § Lint, format and typecheck units |
| `unity` | not yet: this version stops the load on a Unity target, because a target that starts no test must never look green. Its key `mode` (`"edit"`, the default, or `"play"`) is reserved for it | |

Keys every test target can take:

| Key | Meaning |
|---|---|
| `description` | what the target checks |
| `boundary` | only for a target of `.fastgate/local/`: the one boundary it tests. In a boundary's file the file's name says it |
| `reaches` | targets or groups this target's own changes reach too |
| `reads` | globs that select this target whatever their owner, even an ignored path. A read that matches a folder, such as `shared` or `shared/*` over `shared/api`, covers every file below it, so an edit or a deletion there selects the target. Git names no change when a file appears in a folder it ignores, so a target is looked up for one on every change set only where a read or a boundary `include` spells a path into the ignored folder: the part before the first wildcard lies at or below it, as `dist/**` does for an ignored `dist/`. A wildcard that only reaches an ignored folder, such as `web/**` over `web/node_modules/` or `apps/*/package.json` over `apps/target/`, looks nothing up, and the target's key still catches the new file on its next run. To make a gate watch an ignored folder, spell its path in `reads` or a boundary `include`. What `.fastignore` names follows a rule of its own (§ Paths every boundary leaves out) |
| `rewrites` | project-relative files or globs of files that this target alone writes again or creates during its run, such as `["data/input.txt"]` or `["packages/*/types/**"]`. A file it creates keeps the pass for the next run. Set on a boundary, it holds for every target of that boundary. Set on a target with `runner = "parts"`, it holds for each of its parts, but for a file that one of them names itself. No `!` entry, absolute path, `.` or `..`. It must be committed (`04_reuse.md` § Files a run writes) |
| `covered-by` | targets that run this one's work too; when one is selected, this one is skipped. For an edit of this target's files, `--changed` and `gate` select this one, and where it does not run, because it is `opt-in` or a command names others, they select the targets of its `covered-by`. A pass of that target then answers for this one, so it counts the files of this one's boundary too, those that Git ignores by the same rules. It also answers when this one sets `cache-inputs = "never"`, so set the key there too |
| `selection` | `default` (in the full run and selected by changes), `affected` (selected by changes), `opt-in` (skipped by automatic selection). Explicit names and `run --all` can run all three. A target is `default` unless it or its boundary says otherwise; only a target that a local file alone defines starts as `opt-in` |
| `tier`, `budget`, `timeout` | § Time limits |
| `needs` | steps that run before this target (§ Where a step's files go). A target with no `needs` starts while the steps run, so name every step whose output a target reads |
| `wrap` | a command that every process of the target starts under, as in `wrap = ["mise", "exec", "--"]`. Its first word must exist, and counts in the pass key. Never start services in it, because it runs around each process. A run also starts fastgate's own program under it to see which variables it sets, because they count in the pass key: twice when nothing changed, and once more when it sets a variable that fastgate does not know. So keep it quick, and let it start whatever program follows it and pass stdin on. `plan`, `why` and `check` never start it. It must stay in its folder, on this machine's files and with your user: use `cwd` for another folder, and start fastgate itself inside a container or as another user, or the target keeps no pass (FG4026). On Linux the cases of a Rust target share it: it starts once for each case that runs at the same time and each package folder, and every case inherits its variables, folder, umask and limits. So put what must be new for each case, such as `TMPDIR=$(mktemp -d)` or a lock that one case holds, in `case-wrap`. A wrap still starts for each case when it does not end in `exec`, prints something, leaves a process running, loads a library with `LD_PRELOAD`, or runs the test inside itself, as `valgrind` does. On a Rust target it turns off the shared build folders and builds in memory, because the wrapper controls Cargo's environment, and it stops narrowing (§ Which packages a changed data file runs, last bullet); on a Go target Go runs every test. A wrapper that names `git` makes the target run again after each commit |
| `env` | variables for every child of the target. `{root}` in a value becomes the checkout's absolute path, as in `env = { TZDIR = "{root}/testdata/zoneinfo" }`, so one config serves every worktree. Other words in braces stay as written |
| `cache-inputs` | which files decide whether a pass still holds: `"auto"` (default), `"declared"` or `"never"`, for a target that always runs, apart from a gate with nothing else to run (`04_reuse.md` § A gate with nothing else to run) |
| `container-images` | the images its containers start from, as in `["postgres:17"]`. A target that starts containers can then reuse a pass (`04_reuse.md` § Containers) |
| `path-independent` | default `true`. Set `false` when the checkout's own path can change the result, because a pass then stays in its worktree |
| `git-ignore` | nothing any more, like `[cache] git-ignore` and `[cache] default-excludes`. `fastgate check` warns with FG2032 where one is set. To count a file that Git ignores, name it in the target's `reads`, in a boundary's `include` or with a `!` line in `.fastignore` |

`fastgate check` refuses a key the target's runner does not read (FG6002).

### Commands

- With `junit = true`, fastgate names a fresh report file for each launch. It passes the path in `FASTGATE_JUNIT` and in place of `{junit}` in the arguments. Each case in the report is then judged on its own.
- Use `per-file` for test files that run on their own. Set either `command` or `per-file`, not both.

```toml
# .fastgate/boundaries/checks.toml
paths = ["apps/web/**"]

[target.frontend]
runner = "command"
per-file = { files = ["apps/web/**/*.check.ts"], command = ["bun", "run", "{file}"] }
```

`files` matches tracked paths, relative to the project root. That path is the case ID. Give `{file}` an argument of its own.

### pytest

- The first certain failure shows at once and ends the run. The other groups end after their present case, and the verdict names what did not run. A failure that another file may have caused is not certain: that file runs again first, with the files it last passed with or in the project's own order.
- `-x` and `maxfail` in the project's own options keep their number, counted over all groups. `--no-fail-fast` and `fail-fast = false` run every case all the same.
- A suite under pytest-xdist whose tests need PostgreSQL: § A PostgreSQL server for each pytest-xdist worker.
- Keep the virtual environment out of a folder named `.env` (`python -m venv .env`). fastgate never opens a path that holds `.env`, `.env.<name>` or `.cswap`, because it can hold credentials, so it leaves such a folder out of the `PATH` of every test and of every lint, format and typecheck tool. The run says so once (FG6024 warning) when that folder is inside the checkout. It stops a test target (FG6024, exit 3) when the folder holds the program the target starts first, such as `python3`, `pytest` or a `wrap`'s first word, and when `VIRTUAL_ENV` or `CONDA_PREFIX` names it, rather than start the system's copy. A lint, format or typecheck unit whose tool lies there runs that tool, as your shell does, but keeps no pass and warns (FG9002). Rename the folder to `.venv`, which fastgate finds from `cwd` up.

### CMake

- A target whose CTest lists no test fails. Many projects build tests only with an option on, so turn it on: `configure = ["-DSHOP_BUILD_TESTS=ON"]`.
- CTest tests run side by side. One that fails beside others and passes alone gives a warning (FG6016) and no stored pass. Set `RESOURCE_LOCK` or `RUN_SERIAL` on such tests in CMake.
- Write one target for one project. Two targets with the same build options build in one folder, so the second one starts after the first has ended, and an edit to a file of the build runs both again. To run only the tests that an edit changes, let each test keep its own pass: `04_reuse.md` § A CMake test program. A target with other build options or another `wrap` builds in a folder of its own, beside the others.
- Worktrees share compiled C and C++ files and linked programs through a store of fastgate's own, at `cache/<project>/cmake/compiled` in the home. An object or a program is taken only when every file its call read has the same bytes and no header or library would now be found first elsewhere. Nothing is downloaded.
- A call the store does not understand, such as a compile with `-flto`, a precompiled header or `__TIME__`, or a link with a linker script or a map file, runs as usual. The target's log counts the compiles and the links the store answered and names the first reason one was not kept.
- A launcher of the project's own wins: in `configure`, a preset, a toolchain file, the top `CMakeLists.txt`, `CMAKE_CXX_COMPILER_LAUNCHER` or `CMAKE_CXX_LINKER_LAUNCHER`.
- In a shared build a header's `__FILE__` is a relative path, such as `../fastgate-checkout/include/log.h`, with the store or without it. A test that opens files through it may not find them, and fails. Set `share-compiles = false` on that target. A source file that names `__FILE__` itself keeps its whole path.

### Vitest, Jest and Bun

- To give Bun an exact list, replace `paths` with `test-files = { patterns = ["src/**/*.test.ts", "!src/slow/**"] }`. Its `patterns` apply in order under `cwd`, and the last match wins. A leading `!` removes matches. At least one file must match. For a prepared copy set `test-files.root` to the original project-relative folder. The runner checks each selected copy against the original before starting Bun.
- Use `bunfig = "bunfig.unit.toml"` for a custom file under `cwd`. Its contents count in the pass. Any `args` with `test-files` run fresh with FG6044 because Bun can take extra paths and change the selection.
- Set `runtime = "bun"` on a Vitest target to start its installed Vitest script with Bun. Leave out `executable` and `launcher`. The default runtime is Node.

- Install the packages first, because fastgate installs nothing.
- Leave the reporter, the worker count and the snapshot mode out of `args`. fastgate sets them and refuses those flags.
- Update snapshots with the tool itself. A missing snapshot fails, as on CI, and so does a Vitest file with an obsolete one.
- Vitest needs version 3 or newer, and Jest 29 or newer. Run an older one as a `command`.
- fastgate is tried against Vitest 3.2.7, 4.1.12 and 5.1.2, Jest 29.7.0 and 30.5.2, and Bun 1.5.0. Another release can word a crash or a broken file differently, so compare one red run with the tool's own output after you move to a new major version.
- When a test process crashes, Vitest 3 stops and names no file. fastgate then fails each file that had not ended and says that the crash was in it or in another one. Later versions name the file and run the rest.
- A skipped test does not fail the target. The verdict line counts it, as in `2 skipped`. A forgotten `.only` fails in Vitest and Bun. In Jest only the skipped count shows it.
- When the package's own script must pick the test files or load its own config, end `launcher` with `{args}`, as in `launcher = ["bun", "run", "test:unit", "{args}"]`. fastgate then runs that command and hands it the paths, the reporter and the flags it would give the tool. The script must pass them on and end with the tool's exit status. For Bun it also schedules the files. Such a target takes no `executable`, always runs fresh, and says why, so leave out `cache-inputs`; `"declared"` is refused.

### .NET

- Leave the report, the width, the configuration, `--filter`, `--no-build` and `--no-restore` out of `args`. fastgate sets or refuses them.
- A case is `<project> <class>.<test>`, with `[<framework>]` after a project whose tests ran on several. `--case` still runs the whole suite and judges that case alone.
- Under Microsoft.Testing.Platform, every test project needs xunit v3 or the package `Microsoft.Testing.Extensions.TrxReport`. Without it the target is one case, judged by its exit code, and a warning says so. `global.json` turns that platform on from SDK 10.
- Commit `packages.lock.json` when a package version floats, because the target reuses no pass without it.

## Preparation steps

A step prepares what tests read, such as a built bundle or started services. Several targets can `needs` one step. It runs before the targets that need it, and § Where a step's files go says how many times. `12_worked-examples.md` § Preparation steps whose outputs tests read shows a whole project.

```toml
# fastgate.toml, or a file it includes; never a boundary's file (FG2053)
[step.web-dist]
description = "Build the web bundle that the server's tests serve"
command = ["sh", "-c", "cd web && exec bun run build"]   # a step has no cwd: it runs from the project root
inputs = ["web/src", "web/index.html", "web/package.json", "bun.lock"]   # literal paths keep runs side by side
outputs = ["web/dist"]       # what the tests read; leave it out when the step writes nowhere tests read
timeout = "10m"              # default 60m; past it the step fails
env = { NODE_ENV = "production" }   # `{root}` is filled as in a target's `env`; never set PATH here
```

| Key | What to write |
|---|---|
| `command` | the program and its arguments, run from the project root. Write `cd` into a shell command when the tool needs another folder |
| `inputs` | files and folders the step reads. They count in the pass key of every target that needs the step, even outside its boundary or Git-ignored, and a change to one selects those targets. Without `inputs`, every Git-ignored file of the checkout counts as it is right after the step, because the step may read any, while a file that Git lists counts only when the boundary or `inputs` names it. `fastgate check` hints at such a step before a target whose boundary leaves out a file that Git lists. What the step itself writes does not end the reuse. An ignored file that anything else writes later, such as a report of another target's tests, makes the step's targets run once more: name the step's `inputs`, or leave the file out in `.fastignore` |
| `outputs` | files and folders the step writes that tests read. One that Git ignores counts in no key, unless the target's own sources or its `reads` name the file itself: then it counts as the steps left it, and the pass is kept in the same run if nothing but the `outputs` changed while the steps ran. `dist`, `dist/` and `dist/**` mean the same. On Linux, the pass also checks the content of such a file where a test opened it and it lies inside the boundary, as the steps left it when the target started. Its subfolders count too, up to 1,000 of them for one target. With more, only the files directly in the folder named here are checked, and FG2051 says so. A `node_modules`, a `target` and a folder marked as a cache are not looked into. A step that writes something else each time, such as the time of the build, starts each target that reads the file again whenever it runs. When a test itself changes such a file after it read it, name the file in the target's `rewrites`, or its pass is not kept (FG6038). A step may clear a folder that it names here and make it again, as `rm -rf dist` does. One that Git tracks counts by its content, so a step that writes the same again keeps the pass. fastgate trusts that only the steps write such a file: it does not see another edit that is undone while a step runs. After the steps, a write to a tracked one during a target costs that target its pass, unless the `rewrites` of the target name the file |
| `timeout` | the step's limit, default `60m` |
| `env`, `wrap` | the step's own variables and wrapper, as a target's. What the wrapper sets counts in the target's pass key |

- A step passes only when its command exits 0 within `timeout` and every process it started has ended, because a target must not read an output that is still being written. So a service it starts must leave its process tree, as `docker compose up --detach` does. When a step fails, each target that needs it does not run (FG6025) and the run exits 3; the other targets still run.
- fastgate looks for a pass before it starts a step, so a reused target starts no step.
- When targets run one after another behind one step, a target stores no pass if a file it counts changed after the step ran, because the step saw the older file. The next run starts it again.
- `outputs` makes the run serial, and so does an absolute input, or an input with `*`, `?`, `[` or `{`, when every target lists the same steps. A serial run warns (FG6015) and takes a lock for the whole account. While another run holds that lock, this run cannot start and exits 3. So name literal paths in `inputs`, and leave out `outputs` unless the tests read the files in the checkout.
- A step does not see the target's own `env`. When the target sets a variable that the step inherits, such as `PGSERVICE` or `PATH`, the inherited value counts in the target's key, so a change to it runs the target again even though the target's own value did not change. Set the variable in the step's own `env` too when the step should not depend on it.
- A target stores no pass when its step sets `PATH` in `env`, reads or writes an absolute path outside the checkout, or names no `inputs` while the target has `cache-inputs = "declared"`. `cache.why` names the reason.
- `needs` on a Go target turns off the skip of unchanged packages, and on a Rust target it stops narrowing (§ Which packages a changed data file runs, last bullet), so a run over a change runs all of that target. Put a step on the narrow target that reads its output, not on the whole workspace's target.

### Where a step's files go

- Every step and every process of a target gets `FASTGATE_RUN_DIR`, the path of a folder that no other run sees. Write what a step makes there, and have the tests read it from there, because files in it need no `outputs` and so keep the run parallel.
- Two or more parallel targets that need the same ordered steps share one recipe. Each gets a private copy of its regular staged files. A hit waits for a peer's shared preparation to finish and is checked again before it can count.
- A shared recipe runs at most twice. If a file or folder revision changes during a successful first attempt, fastgate repeats the entire recipe with fresh staging. Replacing a file with identical bytes counts, as does creating and deleting a child. So does any new entry in a folder that holds a listed file, an ignored log included, unless the folder's `.fastignore` excludes cover every possible new name there: keep a target's logs and scratch out of such folders while steps run, or exclude the folder whole. If an input moves in the second attempt too, the consumers start and store no pass, because nobody can say what the steps read: `cache.why` names the file. Two changes keep the pass: a step that leaves a correct file alone, or `outputs` that name the file. An ignored file that a step writes again and no step names in `inputs` keeps the pass anyway, because it counts as it is right after the step. When the file holds something else than the step read, the run also warns with `FG6046`, because the results may not fit the files as they are now. Missing proof blocks the consumers with `FG6025`. A failed command is never retried. Check `cache.preparation` in the run JSON or `fastgate why` for changed paths. Leave unchanged outputs untouched. Use `FASTGATE_RUN_DIR` for temporary work.
- A worker also checks the inputs just before the consumer starts. It holds each folder by name only, because the steps have ended by then: a file added or removed there counts, and an ignored log written beside a tracked file does not. FG6025 distinguishes changes during preparation from changes since preparation. It can name up to three other active targets. Check their writes too, because overlap alone does not identify the writer. When the change is a new folder Git ignores, such as an installed `node_modules`, it gives the `.fastignore` line instead.
- After the steps, a file that Git ignores stops a consumer only when a step names it in its `inputs`, or when the `command` of a step or of the consumer starts it as a script. This is so for whatever another target's command makes, such as a report or a generated file. A listed file, an installed package and a tool still stop it with FG6025. What else moved costs the consumer at most its pass, and `cache.why` names the file:

  | The steps of the consumer | The file | The consumer |
  |---|---|---|
  | each names its `inputs` | is new | keeps its pass |
  | each names its `inputs` and its `outputs` | was there, and changed or is gone | keeps its pass |
  | one names no `outputs` | was there, and holds something else now, but no build tool wrote it | keeps no pass, and the run warns with `FG6046`: the step may have made the file |
  | one names no `inputs` | is new | keeps no pass: the step may have looked for the file. The second time in a row, the run warns with `FG6046` |
  | one names no `inputs` | was there, and was written again or is gone | keeps no pass, and the run warns with `FG6046`: the step may have read the file |

  So name the `inputs` of each step, and add a folder that no test reads to `.fastignore`. A file there counts for nobody.
- Name the `inputs` of every step in a project that also builds. Then what the build tools of the run's other targets write in their own folders, such as a program in Cargo's target folder, neither repeats the steps nor stops a consumer, and the pass is kept. A step without `inputs` may have read such a file: a program built again while the steps ran makes them run once more, and one built again after them costs the consumer its pass and gives `FG6046`. This holds for the folders that a tool names itself (Cargo, CMake, Go) and for .NET's `bin`, `obj`, `artifacts` and `TestResults`. What the command of a `command` target writes while the steps run still makes them run once more, because fastgate does not know its folder.
- A tracked marker such as `scratch/.gitkeep` does not make every temporary sibling an input. Exclude unused scratch with `/scratch/` in the root `.fastignore`. Git ignoring a file alone does not say that checks can ignore it. Declared reads, possible exceptions and visible inputs remain protected.
- If `FG6038`, `FG6025` or the note on changed inputs says that `scratch/rust/debug/helper` is under the folder declared as target-dir by `builder`, that target declares the build location. Any process could have changed the file. Other suites still count reachable programs, even when the builder was skipped. If a suite needs the helper, publish it outside the build tree before lookup or through a step in `needs`. Run the published file and declare that same path, for example `command = ["published/helper"]` and `reads = ["published/helper"]`. Use the suggested anchored rule in the nearest `.fastignore` only after verifying that no step, test or external tool reads anything under the build folder.
- For example, the note can identify `scratch/rust/debug/app.d` as probable Cargo dep-info. Other build tools can read this dependency list. When only `scratch/rust/debug` moved, the folder stamp cannot tell which child changed. Replacing a file with identical bytes can still change the stamp.
- Keep Cargo scratch outside the watched tree and publish only changed artifacts to a separate folder such as `published/`. If no step, test or external build tool reads anything under `scratch/rust/`, follow the hint and add `/scratch/rust/` to the root `.fastignore`. Check for readers in scripts too. A declared input, a keep rule or a command that could reach the folder through `../` can suppress the suggestion. Never exclude a tree containing a binary or generated input the checks read. Ignoring only `*.d` cannot prevent a directory revision change.
- Declare the inputs the step actually reads. For example, `inputs = ["proto", "scripts/generate.sh"]` selects its consumers for an edit, addition or deletion under `proto/`. Use `"proto/**/*.proto"` for just that file type if the step reads no other files there. A folder or glob alone does not select a consumer on a README edit. If an ignored file, link or submodule may match and Git cannot prove it unchanged, `unverified-input` keeps the consumer selected. The retry needs no new declaration.
- Otherwise each target runs the steps it needs itself, in its own folder. So when two targets list different steps, a step they share runs once for each of them.
- A folder that holds something other than files and folders, such as a pipe or a link, is not copied: the targets then share the one folder.
- A serial run (`outputs`, above) has one folder for the whole run, so every target in it must list the same steps in the same order. When two list different steps, the run stops with FG8011 and exits 3.

## Selection: from changed paths to targets

Use `fastgate plan --explain <path>` to see what one path selects. Use `fastgate why <target> --changed <ref>` for one target.

1. Each matching boundary counts the change unless its filters skip the path. Changes reach its test targets and the boundaries that use it. A target's `reads` also selects that target, even for an ignored path.
2. If no active boundary matches, the first matching `[[rule]]` can assign `owner = "<target or group>"` or set `ignore = true`. A rule matches its `paths` minus its `except`. Use `selects` in a group to pick targets directly or `reaches` to follow more names. `@default` means every default target. A file that a rule gives away also counts in the pass of every target the owner leads to, opt-in ones included, but a file that Git ignores never does, so name that one in `reads`.
3. An ordinary path outside all boundaries with no matching rule or reader selects nothing. Three kinds of path are not ordinary:
   - Every pass counts a lockfile or toolchain file at the project root or above it, such as `Cargo.lock`, `pnpm-lock.yaml`, `rust-toolchain.toml` or `.mise.toml`, each `.gitignore`, `.gitattributes` and `.gitmodules`, each tracked `.env` or `.env.*` file but `.env.template`, because fastgate never opens one, and `.fastgate/reads.toml`. A change to one selects every automatic target, also when a boundary or a rule owns it. When no check reads it, say so with an `ignore` rule or a line in `.fastignore`. Then no pass counts it, and a change to it selects nothing.
   - A file behind a link that Git tracks selects each target that counts the link.
   - A changed tracked symlink may redirect inputs, so fastgate can select all automatic targets.
4. Within the selected targets, native build information can narrow the package list. Name a boundary or target alongside `--changed` to limit the result, as in `fastgate run frontend --changed main`.
5. If changes select nothing, report that no tests ran. If no path changed at all, `fastgate run --changed` exits 3 (FG6026).

An active boundary always wins: a rule decides only a path that no boundary owns, or that every owning boundary's filters leave out. Write rules and groups in `fastgate.toml` or an included file:

```toml
# fastgate.toml
[group.everything]                   # a group is an owner that is not a target
description = "Files every default target reads"
reaches = ["@default"]               # follows each name's own `reaches` too

[group.web-only]
selects = ["web"]                    # picks `web` directly, and follows nothing further

[[rule]]                             # rules are tried in order, and the first match wins
paths = ["config/**", ".mise.toml"]  # globs from the project root
except = ["config/README.md"]
owner = "everything"

[[rule]]
paths = ["tools/editor/**"]
ignore = true                        # no check reads these; a target's `reads` still selects one
```

- A rule takes exactly one of `owner` and `ignore` (FG2015). A group takes exactly one of `reaches` and `selects` (FG2016).
- An opt-in target is never selected by a change, through a group or otherwise.
- `fastgate check` warns about a rule that matches no tracked file (FG4010) or never wins (FG4011).

## Lint, format and typecheck units

A unit is a target whose `runner` is one of these tools. Its `rung` must match, else FG9008:

| `runner` | `rung` |
|---|---|
| `ruff`, `oxlint` | `"lint"` |
| `clippy` | `"lint"` or `"typecheck"` |
| `oxfmt`, `rustfmt` | `"format"` |
| `mypy`, `ty`, `tsc`, `bun-check` | `"typecheck"` |

This is a filled example for one Rust crate whose test target `core` belongs to the `crates` boundary:

```toml
# .fastgate/boundaries/crates.toml, below the boundary's own keys
[target.core-clippy]
runner = "clippy"
rung = "lint"
version = "0.1.100"          # `cargo clippy --version` prints `clippy 0.1.100 (…)`
follows = ["core"]           # runs when a change selects the target `core`

[target.core-rustfmt]
runner = "rustfmt"
rung = "format"
version = "1.11.0-stable"    # `rustfmt --version` prints `rustfmt 1.11.0-stable (…)`
follows = ["core"]
```

Both need a `rust-toolchain.toml` or `rust-toolchain` that names one exact, installed release. With `channel = "stable"`, with `"1.100"` or without the file, the unit stops with FG9004 and exit 3:

```toml
[toolchain]
channel = "1.100.0"
components = ["clippy", "rustfmt"]
```

| Key | What to write |
|---|---|
| `version` | the exact version, as `<tool> --version` prints it, without the build hash. Another version stops the unit with FG9003 |
| `follows` | the test targets, groups or other check units whose selection selects this unit, on any rung: a changed path, a changed config file of a native unit, or a Git-ignored file a target counts. With no explicit list the unit follows its boundary. An explicit list replaces that: name the boundary too when any of its files should run the unit. A run that leaves the unit out for a file of its boundary warns with FG9021 |
| `reads` | globs that select the unit by themselves. |
| `root` | the unit's working folder, relative to the project root |
| `paths` | the files or folders it checks |
| `executable` | the tool's path, relative to `root`, such as `.venv/bin/ruff`. It takes no `..` (FG9002): for a tool above `root`, as in a workspace with one `node_modules` or `.venv` at the top, use `launcher`. Without either, the tool comes from `PATH` |
| `launcher` | words before the tool, such as `["uv", "run"]`. fastgate then looks for the tool from `root` up, in `.venv/bin` for `uv` and in `node_modules/.bin` for `bun`. Under `["bun", "run"]` or a bare `["bun"]`, flags allowed, fastgate hands Bun the file it resolved, such as `./node_modules/.bin/tsc`, so a package script named after the tool never runs in its place |
| `args` | extra words for the tool |
| `project-file` | for `tsc` and `bun-check`: its config. Without it, the nearest `tsconfig.json` from `root` up. A project with `references` is refused |

- Never name a unit in a rule, in `reaches` or in `selects` (FG9009), because the test plan is made without units.
- Lint and format units check the changed files. Typecheck and Clippy units check their whole scope. A change to `fastgate.toml` or to a tool's own config makes a unit check its whole scope.
- Format the whole project once before the first `fastgate gate`, because that first change to `fastgate.toml` checks every file.
- A `command` target with `rung = "lint"`, `"typecheck"` or `"check"` is a command unit. `fastgate gate` runs it on that rung, inside the gate's lease, and the rung's row lists it under `commands`. A rung may hold command units alone.
- It runs when a changed path reaches a name it `follows` or matches its own `reads`, and every default unit runs when the test plan is the full run. An opt-in unit runs only by name.
- Declare Git-ignored inputs in the unit’s `reads`, so a change can select the unit even when `git status` shows nothing.
- It answers from its stored pass when nothing it reads changed.
- It fails the rung when its command fails.
- It skips itself when a command unit named in its `covered-by` runs. A native unit never stands in for it.
- The check rung selects its command units from the tree as it finds it when the tests end.
- `fastgate lint` and `fastgate typecheck` alone refuse it with exit 3 and name the gate. `fastgate run <name>` runs it alone.
- It counts as the rung's unit for FG9014. It never stands in for a native unit on a source file FG9016 covers (`03_commands.md` § `fastgate gate`), so a changed one of those still needs a native unit.
- A command unit can also take `rung = "format"`, which the gate runs and reports with the lint rung. `follows` may name a native unit, so a change to that tool's own config selects the command unit too.
- A command unit takes every key a `command` target takes, `env`, `wrap`, `needs` and `budget` included. A native unit refuses those keys (FG6002).
- `12_worked-examples.md` § Command units on the gate's rungs shows ESLint, a formatter check, a cross-target check and a check-rung script beside native units.
- No unit edits a file. Run the tool's own fix command to fix findings.
- `fastgate gate` cannot pass while its lint or typecheck rung has no unit (FG9014). When the project has none on purpose, say so: `[gate]` then `without = ["lint", "typecheck"]`, or only the one. A rung listed there must have no unit (FG2013). A Rust project whose only unit is Clippy as `"lint"` needs neither a typecheck unit nor `without`: the gate's typecheck rung takes that Clippy's pass (§ Clippy and rustfmt). A project that also has Python or TypeScript still needs a typecheck unit for those files.
- `[gate.without-paths]` lists, per rung, the paths a project leaves unchecked on purpose: a changed source that a glob there matches, and that no unit checked, needs no unit's pass on that rung, so it does not stop the gate with FG9016. Use it for a gap the project accepts, such as scripts no linter is set up for, a vendored crate, or generated code no checker reads. Keep each glob as narrow as the gap:

  ```toml
  [gate.without-paths]
  lint = ["scripts/**"]                  # one-off scripts the project does not lint
  typecheck = ["tests/fixtures/**/*.py"] # fixture files mypy is not meant to read
  ```

  - It changes no selection, no unit's arguments and no other rung. A target or command unit that reads a waived file is still selected by its edit, on every rung, and its failure still turns the gate red. A finding in a waived file still fails the rung. A file a unit checked counts as checked even when a glob also names it.
  - It covers every kind FG9016 names: Rust, Python, TypeScript and JavaScript.
  - The rung's row says `<rung> · intentionally unchecked <n> (<path> via <glob>, …)`, and `--json` lists each one under `waived` with its `path` and `rule`. A rung that left nothing out says nothing.
  - Each glob starts with the folder or file it leaves unchecked: its first component, and the first of every `{a,b}` alternative, holds no `*`, `?` or `{`, and no glob holds a character class `[...]`. So `apps/x/tests/**`, `{api,web}/scripts/**` and `api/generated/**/*.py` load, and `**`, `*.py`, `**/*.rs` and `**/*.*` are refused (FG2013), because they waive a whole language in every folder: to leave a whole rung out, write it in `without`. `/` is the only separator, and a glob with `\`, a leading `/` or `//`, a drive such as `C:` or `C:foo`, a `..` component or a leading `!` is refused too. A rung that `without` names takes no paths.
  - Set it in `fastgate.toml` or a file it includes, never in `fastgate.local.toml`, `.fastgate/local/` or `fastgate.extra.json` (FG2018), because one person's file would let a change pass unchecked where a merge does not see why.
  - A glob that matches no tracked file is stale or misspelled: `fastgate check` warns (FG9020). A glob that matches nothing a change touched is normal and quiet.
  - It never answers FG9014: a rung with no unit still needs `without`.

### Clippy and rustfmt

- Clippy needs Rust 1.97 or newer and a committed `Cargo.lock`.
- A Clippy unit at the workspace root checks every workspace package. One whose `root` is a member checks that member. Choose packages with `args = ["--package=<name>"]`.
- `args` also takes `--features=<list>`, `--all-features` and `--no-default-features`.
- `args = ["--target=<triple>"]` checks the code for another system, such as `x86_64-pc-windows-msvc`, under the same stale-build guard. The pinned toolchain must hold that target's standard library (`rustup target add <triple>`), or the unit could not run. Each such unit builds in a folder of its own, `for-<triple>` below the folder of the workspace's other units, so Clippy checks it beside them and no build of the tests waits for it. That folder takes about as much disk space as one `cargo check` of the workspace: 1.3 GB for one with 400 packages.
- Clippy runs with `--all-targets` and `--no-deps`. Set `all-targets = false` or `no-deps = false` under `[rust]`, `[rust.lint]` or `[rust.typecheck]` to change that, in `fastgate.toml` or a file it includes, because a local file may not change what the gate checks (FG2018).
- A warning from Clippy fails the unit.
- Name another folder for `clippy.toml` with `CLIPPY_CONF_DIR` under `[env]` in Cargo's config. A unit could not run when a package's build script sets that variable, because fastgate cannot tell which config counted.
- Every Clippy unit of a workspace builds in one folder, whichever packages it picks, so the outside crates are compiled once for all of them. A unit with `--target` has its own. Units of different workspaces run side by side.
- Clippy builds in the target folder of the workspace's `runner = "rust"` tests, so what both need is compiled once. That holds when all of these tests build in one folder, the folder lies in the checkout, Git ignores all of it, no Cargo config names a `rustc-wrapper`, and both calls use the same compiler, Cargo configs and variables. Cargo reads the `.cargo/config.toml` files above the folder it starts in: the unit's `root` for Clippy, and the target's `cwd`, else the project's root, for the tests. So a `.cargo/config.toml` beside a nested workspace, or an `env` or a `wrap` on a test target, keeps the two apart, because each build would otherwise run the other's build scripts again. Otherwise the workspace's units share one folder in fastgate's home. Cargo lets one build at a time into a folder, so a lint beside a test build waits for it, and the unit then prints `waited for another Cargo build in <folder>` (`waited_for_build_in` in `--json`). Raise the unit's `timeout` when it runs out behind a long test build.
- In that shared folder, C code of an outside crate, such as `aws-lc-sys`, `librocksdb-sys` or a bundled SQLite, is built once for Clippy and the tests. Cargo runs a build script again for other profile values, and the tests' build has `debug = 0`. So Clippy's Cargo gets the tests' values of `[rust.test.profile]` for the crates that `cc` or `cmake` compiles for, and for what their build scripts need. Every other crate, your findings and the tests' build stay as they are. Your own `cargo clippy` in the same `target/` has other values there, so it builds the C code for itself, and the crates above it once. A `debug` level other than 0 in `[rust.test.profile]`, a `[rust.test.profile.dependencies]` table, a target with a `profile` of its own and C code in a crate of the workspace keep two builds.
- A passing Clippy unit on the lint rung also covers the gate's typecheck rung for every module it checked, because Clippy runs the compiler's full type check before its lints. One Clippy unit, as `rung = "lint"`, then covers a changed Rust file on both rungs (FG9016), and the gate's typecheck rung shows `lint_credit` with the files it took. Only `fastgate gate` does this: a lone `fastgate typecheck` checks its own units only, and with none it exits 3 (FG9014). The unit must run by default, not only by name, and `[gate] without` must not leave out the lint rung.
- A typecheck Clippy unit beside it still runs, because it asks for its own check: a different `all-targets`, `no-deps`, `args`, `root` or timeout checks different code. Keep it only for that check. When it has the same root, version, arguments and timeout as the lint one, the typecheck rung reuses the lint result (`shared_clippy`), and Clippy runs once.
- Traps: a module that no `mod` line reaches, a file read as text by `include_str!`, or code under a `cfg` that is off is never checked, so the lint pass covers none of them, and FG9016 names it. Clippy on the typecheck rung never covers the lint rung.
- For a Rust file outside a package, give rustfmt the edition: `args = ["--edition=2024"]`.

### TypeScript: bun check or tsc

A `tsc` unit runs as `bun check` when Bun 1.5 or later is found for the project, because Bun checks the same program several times faster and keeps its state between runs. fastgate never installs Bun.

- Bun comes from the project's pin first, then `PATH`. The pin is the nearest `.bun-version`, `bun` in `.tool-versions`, `bun` under `[tools]` in `mise.toml` or `.mise.toml`, or `"packageManager": "bun@<version>"` in `package.json`, from the unit's `root` up. Bun's `--version` runs in the unit's folder, so a version manager's shim follows that pin. fastgate asks only for the units a command checks, once per folder, and a Bun that does not answer within 5 seconds leaves the unit on tsc.
- The report names the checker and its version, such as `bun-check 1.5.0`, and so does the pass. Another Bun version checks again.
- The report's `checkers` field and `fastgate why <unit>` name each TypeScript unit's checker. A chosen Bun shows its version, its path and where it came from: the pin file, or `PATH` when the project pins none. Anything else shows the tool, its version and the program a launch finds, marked "as configured" because nothing ran it to verify: an explicit `bun-check`, a tsc the project keeps, or a tsc fallback with its reason. `fastgate why --json` on such a unit has a `checker` field (`08_json-and-exit-codes.md`).
- `fastgate typecheck` and `fastgate run` keep Bun's state in fastgate's home, one file per unit. `fastgate gate` checks with no state, so its pass always has a full check behind it, and a gate reuses only another gate's pass. A failure in any mode clears both passes and the kept state.
- A pass needs Bun's summary to show that it checked the program's TypeScript sources. An empty, skipped or unfinished check could not run (FG9004).
- The unit stays on tsc, with FG9018 saying why, when no Bun 1.5 or later is found, the Bun found is not the pinned one, the project uses Yarn Plug'n'Play, or the tsconfig has `references` or `contentMappers`.
- A Bun check warns with FG9018 when the project installs a TypeScript major.minor other than Bun's, and when `strict` is off, because that is where its parity with tsc is weakest.
- A tsconfig plugin with `transform` stops the unit with FG9018 and exit 3, even with `checker = "tsc"` and always for `runner = "bun-check"`, unless the tsc the unit runs carries ts-patch, because only a patched compiler reports that plugin's errors. That tsc is the unit's `executable`, or `tsc` on `PATH` with each relative entry taken from the unit's `root` as a launch takes it, followed to its package: `ts-patch` itself, or a `typescript` whose `lib/tsc.js` ts-patch changed. A unit with a `launcher` cannot prove it.

To keep tsc, which a project that must match its editor's TypeScript exactly may want, write this in `fastgate.toml`:

```toml
[typescript.typecheck]
checker = "tsc"   # every tsc unit stays on tsc; the default is "bun-check"
```

`runner = "bun-check"` asks for Bun by name, with no fallback. Its `version` is Bun's, as `bun --version` prints it:

```toml
[target.web-types]
runner = "bun-check"
rung = "typecheck"
root = "web"
version = "1.5.0"           # `bun --version` prints 1.5.0
project-file = "tsconfig.json"
follows = ["web"]
```

## Rust targets

Commit `Cargo.lock`. Without it a Rust target stops with exit 3 (FG6020), because fastgate builds with `--locked`. Run `cargo generate-lockfile` to make one.

fastgate chooses how to build. Change these keys only for the reason in the last column:

| Key | Default | Change it when |
|---|---|---|
| `[rust.test] build-once` | `true`: targets with the same settings share one Cargo build | `false` gives each target its own build, so you see which one breaks |
| `[rust.test] one-target` | `"auto"`: a run of one target uses the shared build if it exists, else builds that target alone | `"group"` or `"alone"` fixes the choice, when features differ between the two |
| `[rust.test] share-builds` | `"auto"`: linked worktrees share build folders in fastgate's home (Linux, Cargo 1.100 or newer) | `false` builds in each checkout's own `target/`. `true` shares in the main checkout too |
| `[rust.test] parallel`, or `parallel` on a target | `true` | its cases share something that only one can use at a time, such as a port or a folder: `false` runs them one after another. Otherwise a run can start more cases than it has threads: while they wait for a timer or a server and a whole core is idle, one more starts at a time, as far as the memory goes that the run has or can borrow (`06_queue-and-status.md`; Linux with systemd). None starts so beside a case that failed the last time, or beside a target of another runner |
| `target-dir` on a target | what Cargo picks | a test or a tool needs the build at a fixed path. It turns off the shared build folders and builds in memory for that target, it never joins another target's build, and a folder outside the checkout makes every run over a change look the target up. Checkouts that build into one such folder replace each other's programs, so `fastgate check` names it, also when `CARGO_TARGET_DIR` or Cargo's config sets it |
| `[rust.test.profile] debug` | `0`: no debug info | `"line-tables-only"` gives backtraces line numbers. `"project"` uses the value in `Cargo.toml`. Use it when your tests call `cargo build` or `cargo run` on this workspace |
| `[rust.test.profile] opt-level`, `codegen-units`, `incremental`, `split-debuginfo` | the project's own | you tune build time. `.dependencies` and `.package.<name>` tables do the same for other crates |
| `[retention] old-builds-after-days`, in the global config only | `2`: once a day a run removes old incremental builds that no build wrote for this many days from `target/`, the shared build folders and those of lints (Linux) | `0` turns that off, and also the daily removal of build folders whose checkout is gone or that nobody used for `cache-days`; up to `30` |
| `[retention] old-builds-keep`, in the global config only | `8`: the newest copies of each crate always stay, whatever their age | `1` to `32` |
| `[ram] budget`, in the global config only | off | the machine's owner wants Rust builds in memory. Ask first, because it takes memory from every project |

- In a shared build, a package can get features that another target turns on, as in one `cargo test` over the workspace. A target whose `features` would change another target's tests builds alone.
- A target that names its tests (`lib = true`, `test = [...]`) takes them from the shared build beside a target that tests the same package without naming any, and builds alone in every other run. Each build has its own pass, because features can make a test end differently in the two. So the first run in the other way runs again.
- Run with only one of the several targets of the shared build, such a target runs each time under `one-target = "auto"`, because the build folder decides which build it gets. Run two of them with it, or set `"group"` or `"alone"`, and its pass is reused.
- Try a value for one run first, as in `--set rust.test.share-builds=false`.
- A panic prints its own file and line also with `debug = 0`.
- Plain `cargo` in a worktree builds in that worktree's own `target/`, so its first build compiles everything.
- The same goes for a test that calls Cargo. In the main checkout it can use fastgate's build with `debug = "project"`. With `--target` in its call, as `snapbox::cmd::compile_example` adds, it builds in a folder of its own, also under plain `cargo test`. That makes the first run slower, not the later ones.
- A run waits up to 15 minutes for a shared build folder, and then builds in its own. Its output names the run that holds the folder. `fastgate gate` does not wait for one.
- A project gets one more shared folder, up to four, once its runs waited for the ones it has for as long as filling one took, counted over the last seven days. The machine must have threads and memory for one more run at that moment, and the disk space for one more folder. A worktree waits for a folder that it built in before, because in another one it builds all its own crates again. It moves to a free one once its own waits took as long as that build.
- Two runs of one checkout that build in its own `target/` take turns: the second waits in the queue without threads until the first build has ended. `fastgate queue` names the run it waits for.
- Each target's row in `--json` says where it built in `build_placement` (`disk`, `ram`, `lane`, `mixed`), and why in `build_placement_reason`. `lane` is a shared folder.

### Whole modules: `case-prefixes`

`case-prefixes` runs only the cases of whole modules, such as a crate's database tests:

```toml
[target.store-db]
runner = "rust"
packages = ["store"]
lib = true
case-prefixes = ["db::", "storage::read::"]
```

- Name the tests to build with `lib = true`, `bins = true`, `tests = true` or `test = [...]`. Without one, the key is an error (FG2013).
- Each path starts at the root of its test program, ends in `::`, and must not lie inside another. Each must match a case that `run-ignored` lets run, or the target stops before any case starts.
- `--filter` and `--case` can only narrow the set. The key counts in the pass key, and it belongs on a target, not in `[rust]`.

### Which packages a changed data file runs

A run over a change runs the packages that an edit to Rust source reaches. For an in-scope snapshot or fixture, fastgate cannot see which tests read it. So such a change runs every package, until the target says who reads those files:

```toml
# .fastgate/boundaries/crates.toml
paths = ["Cargo.toml", "Cargo.lock", "crates/**", "rust-toolchain.toml", ".cargo/**"]

[target.rust]
runner = "rust"

[target.rust.data-readers]
"crates/parser/fixtures/**" = ["formatter", "checker --test corpus"]
```

Each line is a glob, relative to the project root, and the packages that read those files. The table, even an empty one, is a promise: **every other file inside a package is read only by that package and the packages built from it.** A changed file in `crates/parser/` then runs `parser` and the packages that depend on it, and one in its `fixtures/` runs the readers too.

- `"formatter"` adds the package and the packages that depend on it.
- `"checker --test corpus"` says that only the integration test `corpus` of `checker` reads the files. It adds `checker` alone, because no package is built from a test. Use it when you can, because the packages that depend on a reader are often most of the test time.
- Leave out a reader that already depends on the package with the files. It runs anyway.
- Include workspace manifests, lockfiles and toolchain settings in the boundary so an edit can select every affected package.
- Both names of a moved file count.
- A glob that matches no file, and a package or a test that does not exist, stop the run and `fastgate check` with exit 2 (FG4015), because the readers of a moved file would be left out.
- A change narrows a Rust target to some of its packages, and its `data-readers` take effect, only when the target sets none of these keys: `packages`, `features`, `filter`, `cwd`, `env`, `wrap`, `needs`, `doc = true`, or the tests to build (`lib`, `bins`, `tests`, `test`). Cargo reads those keys against the package list, so fastgate keeps the exact list you gave. A run over a change runs all of such a target. Keep these keys off the whole-workspace target, and put them on a narrow target beside it.

To find the readers, search the packages for paths that leave their own folder: `../` in strings, `CARGO_MANIFEST_DIR`, `include_str!`, symlinks, and helpers that walk up to the workspace root. A reader that you miss is left out of runs over a change, so a test that the change breaks can stay unseen there. `04_reuse.md` § Runs over a change says what still finds it.

### A fresh database for each case

`database = "<name>"` gives each case its own copy of a PostgreSQL database (Linux, with Docker):

```toml
# .fastgate/boundaries/storage.toml
paths = ["Cargo.toml", "Cargo.lock", "crates/**", "migrations/**", "scripts/migrate.sh"]

[target.store-db]
runner = "rust"
packages = ["store"]
run-ignored = "only"          # the database cases carry #[ignore], so plain `cargo test` skips them
database = "store"
```

```toml
# fastgate.toml
[database.store]
image = "postgres:18"
schemas = ["test_store"]
inputs = ["migrations/*.sql"]
build-template = ["sh", "scripts/migrate.sh"]
env = { TEST_DATABASE_URL = "{url}" }
```

The keys of `[database.<name>]`, which goes in `fastgate.toml` or a file it includes:

| Key | What to write |
|---|---|
| `image` | the PostgreSQL image, such as `postgres:18`. Pin the version production runs. Take its Debian image and not the `-alpine` one, because the C library of Alpine gives memory back to the system after nearly each statement, which costs processor time. Debian sorts text in another order: where production runs Alpine, `initdb-args = ["--locale=C.UTF-8"]` keeps Alpine's order. The image's ID counts, so a tag that moves starts a new server |
| `schemas` | the schemas the template holds: lowercase letters, digits and `_`, at most 40 long, not starting with a digit, no repeats, and none PostgreSQL already has or reserves: `public` and `information_schema`, which every new database has, and any name that starts with `pg_` (all FG2013, at load). fastgate creates each schema before the build, so such a name could never build. Name a schema of the project's own, such as `app` |
| `inputs` | at least one glob, such as `["migrations/*.sql"]`: the files the template is built from. An empty list stops the load (FG2013) |
| `build-template` | the command that builds the template, such as a migration script. It runs from the project root once for each schema, with `{url}` and `{schema}` naming that schema, and again when an input changes |
| `build-env` | variables for `build-template`, such as `{ DATABASE_URL = "{url}" }`. The build starts with a cleared environment: only `PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_COLLATE`, `LC_CTYPE` and `TZ` pass, and fastgate adds `FASTGATE_DB_URL`, `FASTGATE_DB_URLS` and `FASTGATE_DB_BASE_URL`. A script that reads `DATABASE_URL` sees nothing unless `build-env` sets it |
| `env` | the variables each test finds its copy in, such as `{ TEST_DATABASE_URL = "{url}" }` |
| `initdb-args` | arguments for `initdb`, such as `["--no-data-checksums"]`. A change starts a new server |
| `settings` | server settings as `name=value`, such as `["default_toast_compression=pglz"]`, each passed as `-c`. fastgate adds `fsync=off`, `synchronous_commit=off`, `full_page_writes=off` and the connection limit after them. A change starts a new server |
| `connections-per-case` | the most connections one case opens at once on its copy, such as the size of its connection pool, 1 to 9995, default 16. Each case's role gets this limit on every machine; a server with too few runs fewer cases at once instead. A case that opens more is refused (FG7022). Tables that differ only in this key share one server and one template |
| `shards` | the servers that copies spread over, 1 to 16, default 1. Raise it only when one published port runs out of source ports, as Docker Desktop's forwarder does. A pytest `worker-urls-env` database needs 1 |
| `description` | what the database holds |

`env` and `build-env` values take these placeholders: `{url}`, the same as `{url:0}`; `{url:N}` and `{schema:N}`, counted from 0 over `schemas`; `{urls}`, every schema's URL; `{schema}`; `{base-url}`; `{database}`; `{root}`, the checkout's path; and `{container}`, the Docker id of the server container that holds the database. Any other word in braces stops the load, so write `{{` for a literal brace. A target's own `env` fills only `{root}` and leaves other braces as written.

A build that migrates in a container of its own runs it on the machine's network, where `{url}` works as it is:

```toml
# fastgate.toml
[database.app]
image = "postgres:18"
schemas = ["app"]
inputs = ["migrations/*.sql", "scripts/migrate.sh"]
build-template = ["sh", "scripts/migrate.sh"]
build-env = { DATABASE_URL = "{url}" }
```

```sh
# scripts/migrate.sh
exec docker run --rm --network host -e DATABASE_URL app-migrations
```

With Docker Desktop, rootless Docker or Podman, that network is not the machine's own. There the build joins the server's network with `{container}`:

```sh
# scripts/migrate.sh, with SERVER = "{container}" in build-env as well
inside=$(printf '%s' "$DATABASE_URL" | sed 's|@127.0.0.1:[0-9]*/|@127.0.0.1:5432/|')
exec docker run --rm --network "container:$SERVER" -e DATABASE_URL="$inside" app-migrations
```

- A table that names `{container}` in any value has a server with a network of its own. Inside it the server listens on PostgreSQL's own port, 5432, not the published port in `{url}`. Keep the rest of the URL as it is: its user, password, database and search path are the build's.
- The build's environment is cleared, so a project whose Docker needs `DOCKER_HOST` or `DOCKER_CONTEXT` sets it in `build-env`.
- `{container}` changes when the server restarts, so it never counts toward the template's key. Write nothing derived from it into the template.
- Where no container is recorded, `{container}` stops the build or the case with an error, never an empty word.

On Linux with Docker's own engine, any other server runs on the machine's own network, so Docker carries no byte between a test and its database:

- The server listens on `127.0.0.1` alone and asks for its password there. fastgate tries both from outside before a test uses the server: the password has to get in, and a sign-in without one has to be refused. If either goes wrong, fastgate says so in a warning and starts the server again with a published port.
- `docker ps --filter publish=<port>` finds nothing for such a server. Find the container with `docker ps --filter label=fastgate.db.port=<port>`, which works on either network.
- A script that runs `psql` in the container with `docker exec` leaves the port out of the address, as in `psql -h 127.0.0.1`. `psql` then takes the server's port on either network.
- The port stays published for a table that names `{container}`, whose `initdb-args` hold `--auth`, `--auth-host`, `--auth-local` or `-A`, or whose `settings` set `listen_addresses`, `port`, `unix_socket_directories`, `hba_file` or `config_file`. It also does with Docker Desktop, rootless Docker, Podman, WSL and a Docker on another machine. So a table that names `{container}` only to find its server pays for Docker's forwarding in every test: use `--network host` or the label in its place.

- Put a variable that only these cases need in the `env` of `[database.<name>]`, not of the target. Name no `lib` or `test` either, unless you select modules with `case-prefixes` (§ Rust targets). The package's plain target then shares the same build.
- Each case may hold `connections-per-case` connections at once, 16 unless the table sets it, whatever the machine or the run's width, so a case passes or fails alike everywhere. When the server has no room for one more case of that size, the next case waits for one to end, outside its time budget. A server too small for a single case stops the target before any case starts (FG7022): lower the key or ask the user to raise `[db] max-connections` (below). A server that refuses a sign-in because every connection it allows is taken stops the case instead (FG7017), because other runs hold them: wait and run again, and ask the user to raise `[db] max-connections` if it keeps happening.
- A case that opens more connections than its limit, such as a pool larger than `connections-per-case`, is refused by PostgreSQL with `too many connections for role`, SQLSTATE 53300. When the case fails, fastgate reads the test server's own log for a refusal of that case's copy while the case ran, shows the server's line as the cause, with the limit and the key, and the target cannot run (FG7022, exit 3), because the case tested nothing. Set the key to the most connections one case opens at once.
- The server's log is the only evidence, so a client that retries a refused connection and then fails with its own plain error still gets FG7022, and a case whose output only reads like a refusal, such as a test named `rejects_too_many_connections`, stays a plain failure. A refusal in a hook, or one worded in another language because the table's `settings` set `lc_messages`, claims nothing. A log Docker cannot give, or one too large to read quickly, claims nothing either.
- The build starts from `template1`, so the template holds what the image gives every new database, and it signs in as `fastgate_builder`, a superuser, as the project's own image lets its migrations do. So a migration may create an extension that needs a superuser, such as `CREATE EXTENSION IF NOT EXISTS vector` on a pgvector image, or an event trigger. Once the build ended, everything it made passes to `fastgate_owner`, the role each copy's own role acts as, by PostgreSQL's `REASSIGN OWNED`; an event trigger or a foreign-data wrapper, which only a superuser may own, passes to the server's superuser. A copy's own role is never a superuser. Do not put `SET ROLE` in a migration for fastgate.
- The template's build holds one case's room on the server while it runs, because a migration tool opens a pool as a case does. It signs in as a superuser, so the server sets it no limit: a build whose pool opens more connections than `connections-per-case` can leave a case beside it refused (FG7022). Raise the key to the most connections the build or one case opens at once.
- A wait for another run's build of the same template, or for the server's own connections, ends at the target's `timeout` as FG7017. A build command still running then, or one that left a process holding its output, is stopped and fails the build as FG7007, with that cause in its notes.
- A `pytest` target with `worker-urls-env` (§ A PostgreSQL server for each pytest-xdist worker) works apart from all this: its grant is per worker, each worker holding a server of its own for the whole run, so `connections-per-case` sets no limit there, and fastgate reads no server log for its failed tests. A refused connection in that suite is a plain failure.
- The target takes no `case-wrap` and no `doc = true`. Doctests and the build see no database.
- A template that does not build, or a copy that cannot be made, ends the run with exit 3.
- The target reuses its pass. The image, the `inputs`, the files that `build-template` names and the commands of the hooks below count too.
- In a run over a change, a changed, new or deleted file that the `inputs` match, or that a word of `build-template` or of a hook below names, selects every target on the database, wherever the file lies. `fastgate plan` gives it the reason `database`.

A `command` target can name `database` too, whether it runs once or once per file:

- The whole command runs on one fresh copy, and each file of a per-file command gets its own. Every test the launch runs shares that copy. The copy is dropped once the launch's processes have ended, and is never reset or handed on.
- The launch finds its copy in the variables of the table's `env`, in `DATABASE_URL`, and in libpq's `PGHOST`, `PGPORT`, `PGDATABASE`, `PGUSER` and `PGPASSWORD`, which point at the copy, so `psql` with no URL reaches it. `PGOPTIONS` sets the `search_path` to the first schema when `schemas` names one. Every other variable that leads to a database, such as `PGSERVICE` or a second URL, is taken away, one the runner adds included. With no step before the target, such a variable stays out of the pass key too, so a change to it alone does not rerun the target.
- The command gets what is left of the target's `timeout` once its copy and the `after-copy` command are ready, and does not start when nothing is left.
- A command that starts `fastgate db session` or `fastgate wrap-db` itself is refused, because the target's session already serves it.
- `fastgate db copy` and `fastgate db drop <name>` do not work inside a target. They make and drop one more copy only for a command that you start under `fastgate db session` yourself, and exit 2 anywhere else. A copy that nobody drops goes when the session ends.
- `12_worked-examples.md` § Database suites shows a filled command target with `database`.

Commands around each copy, each a table with `command` and, optionally, `cases` (globs over case names):

```toml
# fastgate.toml
[database.app.after-copy]
command = ["sh", "scripts/seed-objects.sh"]   # puts the objects the storage tests read in place
cases = ["storage::*"]                        # only before these cases

[database.app.before-drop]
command = ["sh", "scripts/drop-objects.sh"]   # safe to run twice
cases = ["storage::*"]
```

| Key of `[database.<name>]` | Runs |
|---|---|
| `before-rename` | once on a fresh copy, before its template schemas get their new names, so the project can register the planned names through `FASTGATE_DB_BASE_URL`. It needs ordinary, unpooled copies. A failed command stops the handout |
| `after-copy` | after a copy is made, before the test starts |
| `before-drop` | after the test ends, before the copy is dropped. It removes what `after-copy` made outside the database. Make it safe to run again, because it can run after the test's process is gone or after a setup that did not finish |

- Each command runs from the project root with the test's variables, `FASTGATE_DB_URL`, `FASTGATE_DB_URLS`, `FASTGATE_DB_BASE_URL`, `FASTGATE_DB_NAME`, `FASTGATE_DB_SCHEMAS`, `FASTGATE_DB_CASE`, and the owner's `FASTGATE_DB_WRAPPER_PID` and `FASTGATE_DB_WRAPPER_BIRTH` (its Linux start time). It starts from what the test's launch starts from, so under `env-mode = "strict"` it sees only the declared variables and the tools' own list.
- Arguments are taken as written. `expand = "copy"` fills in `{database}`, `{schema}`, `{owner-pid}` and `{owner-birth}` once per copy, and `expand = "schema"` runs the command once for each schema, with that schema and its URL first. Write `{{` and `}}` for a literal brace. The program's name is never filled in, and a misspelled word stops the load with FG2013. Keep URLs and passwords in the variables.
- A hook has no time limit of its own yet, and the target's `timeout` does not cover it. A hook that hangs for its own reasons holds its copy, and the run, until it ends, so give a command that can wait, such as a network call, a limit of its own.

`fastgate config migrate --databases` shows how each table would look as a resource file of plain commands, with the helper script it runs and the targets that change. It writes nothing. Keep existing database targets on the broker until the converted recipe proves equivalent isolation, recovery and speed. A hook's `cases` keep working, because its step reads `FASTGATE_CASE`. A hook no longer sees the target's `env` or your shell's variables, so set each one it reads in its step's `env`. A `before-drop` hook becomes a `stop` step, which sees only the files under `inputs`. A pytest target with `worker-urls-env` gets a pool of private servers, `copies: { min: 2, max: 16 }`, for the 15 workers that the broker gives at most, or for as many as an old `threads` allowed. fastgate starts fewer where the machine has less room, as the broker does. A refusal names what to change first, such as `shards` or a case glob with braces.

The machine's database servers take their size from `[db]` in the global config, which only the user edits, because every project on the machine shares the servers:

| Key of `[db]` | Default | Allowed |
|---|---|---|
| `memory` | `3g` | the memory cap of each server container, in Docker's form: digits and one lowercase `b`, `k`, `m` or `g`. `3G`, `3GiB` and `0g` stop the load (FG2013), unlike every other size key, which takes `GiB` |
| `tmpfs` | `2g` | the size of each server's in-memory data folder, in the same form |
| `max-connections` | `400` | 10 to 10,000 |
| `idle-stop-minutes` | `30` | at least 1. A shared server that no run has held this long stops itself |

- A shared server stops itself once no run has held it for `idle-stop-minutes`, even when the fastgate home that started it was deleted, as a CI job or a test does with a temporary home. Each run holds the server from the moment it joins until it ends, and so does the command a `fastgate db run` starts, so the server outlives a starter that died. A process that died lets go with it. So a long quiet test keeps its server, and a run within the idle time joins the warm one. Docker then removes the container and frees its memory.
- The server needs `sh` and `psql` in its image to stop itself, as the official `postgres` images and the images built on them have. Without them fastgate warns once at the server's start, and `fastgate db gc --stop` in that home stops it.
- A server made for one run alone, as for pytest-xdist workers, ends with its run as before.

### A PostgreSQL server for each pytest-xdist worker

A `pytest` target can give each pytest-xdist worker a PostgreSQL server of its own (Linux, with Docker):

```toml
# .fastgate/boundaries/api.toml
[target.api-db]
runner = "pytest"
cwd = "services/api"
split = false
database = "api"
worker-urls-env = "TEST_WORKER_DATABASE_URLS"
```

- The `[database.<name>]` needs one shard and no commands around copies.
- fastgate sets the controller's `DATABASE_URL`, and puts one URL per worker in the named variable, separated by spaces in worker order. The tests pick theirs by the worker's index.
- fastgate sets the worker count from the run's grant, at most 15, so `args` may not set it: no `-n`, `--numprocesses`, `--maxprocesses`, `--tx` or `--px`.
- Another service that the suite shares, such as a storage server that its `wrap` starts, needs room for 15 workers. A smaller fixed limit can pass on a small machine and fail on a larger one.
- The workers inherit none of the controller's libpq variables, such as `PGHOST`.
- Each of these URLs, the controller's `DATABASE_URL` included, sets the search path to its copy's renamed schema with `?options=-c%20search_path%3Dtest_<hex>`, as a copy's `{url}` does, so a plain query finds the tables. A fixture that derives a worker's own database name from the URL, such as `<name>_gw0`, takes the name from the URL's path, before the `?`.
- The tests must close the databases they create before the controller exits.
- `--filter`, `--case` or a current `[[skip]]` entry for it stops the target with FG6024 and exit 3, because the suite runs whole or not at all.
- The pass key holds the database's state: its image, server settings, `inputs`, build commands and hooks. So an unchanged suite reuses its pass, and a changed migration runs it again.

## TypeScript, Python and Go settings

`[typescript]` covers JavaScript too. These keys change speed and not the verdict:

| Key | Default | What it does |
|---|---|---|
| `parallel` in `[lint]`, `[format]` or `[typecheck]`, or in a language's table such as `[typescript.lint]` | `true` | `false` runs oxlint, oxfmt, tsc, Ruff, ty, Clippy and rustfmt on one thread. rustfmt reads `[format]` and `[rust]` alone. mypy has no such setting |
| `parallel` in `[test]`, `[rust.test]`, `[go.test]`, `[typescript.test]` or `[python.test]` | `true` | `false` runs the tests of each test target one after another. It never applies to a `command` target. For a service that has room for only some workers, give the service more room instead (`06_queue-and-status.md` § Limits for one project or target) |
| `[typescript.typecheck] checker` | `"bun-check"` | `"tsc"` keeps every `tsc` unit on tsc. § TypeScript: bun check or tsc |
| `[python.typecheck.mypy] incremental` | `false` | mypy keeps its cache between runs, in fastgate's home. Leave it off where a tool writes files with old times, such as `cp -p` or `rsync -t`, because mypy then misses the change |

For Go:

- A Go target runs all its cases. `-run` and `-skip` in `GOFLAGS` have no effect, and fastgate warns. Use `--filter` or `--case`.
- Go builds with `-trimpath`, so `runtime.Caller` returns an import path and not a folder. Set `trimpath = false` on a target whose tests find their files through it.
- Set `-race`, `-tags` and other flags in `GOFLAGS` in the target's `env`.

No fastgate key changes which code is checked or what a failure means, such as a `strict` flag or a Ruff rule. Set those in the project's own files. fastgate refuses such a key with FG2037, and the message names the file it belongs in.

## `fastgate check`

`fastgate check` checks every key, type, value, name and glob. It compares boundaries and rules with the files Git tracks. A fresh file must enter the Git index before that comparison can see it.

Review boundary warnings under § Warning switches. These additional warnings help verify selection. Warnings alone keep exit 0.

| Code | Warning | Fix |
|---|---|---|
| FG4010 | a rule matches no tracked file | fix its globs, or delete it |
| FG4011 | a rule matches tracked files but never wins | an earlier rule takes them; reorder or narrow |
| FG4013 | an owner reaches no target a change can select | point its `reaches` at a default or affected target |
| FG4014 | a `reads` glob matches no tracked file | fix the glob |
| FG4015 | a target's `data-readers` does nothing, or Cargo could not list the packages to check its names. An entry that names something that is not there is an error, exit 2 | § Which packages a changed data file runs |
| FG4016 | Cargo or Go could not list the packages, so the entries of the reads table went unchecked; or a Rust package with a build script or a proc macro has no entry of its own, so an edit to a file that only its build reads and the boundary leaves out keeps the pass; or a Go target is built from a package with cgo, SWIG or assembly and keeps no pass. An entry that names something that is not there, a glob that matches no file, or a table that cannot be read is an error, exit 2 | `04_reuse.md` § The reads table |
| FG9017 | a native unit checks a language on one of the lint and typecheck rungs, and no unit on the other rung checks the same folder, so the first edit to such a file stops `fastgate gate` with FG9016. It counts only a folder that holds a tracked file of the language, so Oxlint over JavaScript alone needs no `tsc`, and it stays quiet for a rung that `[gate] without` names. It also stays quiet for a default Clippy unit on the lint rung, which covers typecheck itself | add the unit the note shows, in the same boundary file, and set its `version` to what the tool prints. The note copies `root`, `launcher`, `follows` and the executable's folder, and suggests Clippy for Rust, mypy for Python and `tsc` or Oxlint for TypeScript. A project may use `ty` in place of mypy |
| FG9018 | a `tsc` unit stays on tsc, and the note says why, or a Bun check notes a TypeScript version other than the project's or `strict` off | install Bun 1.5 or later, match the pin, or keep tsc on purpose with `[typescript.typecheck] checker = "tsc"` |

Its hints are advice and no fault, such as a project with tests that no target covers.

### Find the files a test reads: `fastgate check --reads <target>`

A file a test reads that no boundary path, `include` or `reads` names is not counted, so an edit to it reuses the pass. A tracked doc a test reads is the common case, because docs are skipped by default while `docs = "exclude"`. `fastgate check --reads <target>` finds such files. It runs the target once, fresh, with the steps before it, under a watch of the whole checkout, and lists each file the target opened that its pass does not count, with the line that counts it:

- a file in the target's boundary, or in one it uses, that the filters leave out, such as a doc: `include` on that boundary;
- a file outside those boundaries: `reads` on the target;
- a file Git ignores: the same lines. Linux can count an eligible read only if the run observes it. An ordinary run can watch up to 4,096 folders. The audit can watch up to 65,536. The suggested line counts the file on every system.
- a program in Cargo's build folder that nothing counts, such as `target/debug/app` when a test of another package starts it: `reads` on the target. The report says so in a sentence of its own, and `--json` marks it with `program`. Without the line, the old pass still answers after a new build of the program. This holds for a `command` target too, also when a `.fastignore` line such as `/target/` leaves the folder out, because `reads` wins over that line. A `command` target, or one with a step before it, gets no such sentence when its pass counts the program's sources, because nothing says which programs a command or a step builds. When they only start the program, add the line yourself.

```text
`ui` opened 2 file(s) outside its initial pass key
  api/input  listed by Git, outside the target's boundaries
  web/README.md  listed by Git, in a boundary whose filters leave it out

to count them on every system, commit these lines in .fastgate/boundaries/front.toml:

include = ["web/README.md"]

[target.ui]
reads = ["api/input"]
```

- Commit the lines you agree with. Only a committed line counts.
- What Cargo keeps in its build folder for itself, such as its locks and fingerprints, is not listed. Neither is a program that the target builds from files that count. When rustc's note on a program's sources is gone, the report does not say that nothing counts it: the program stands in the list like any other file.
- For a file that a step reads, name it in the step's `inputs` instead of `reads`, because then it counts for every target that needs the step. The steps of a `parts` target, or of one of its parts, run before the watch begins.
- Each line goes in the boundary's own file. `include` goes above the first `[target.<name>]`, and `reads` under its target's header. Add to the list when the key is there already.
- It answers from no pass, stores none and keeps nothing a later run reads. A failing target still gives its list.
- The kernel does not say which program opened a file, so a file another program read meanwhile, such as an agent's search, shows up too. Check each one before you add it.
- Only Linux can watch: elsewhere it exits 3 with FG2055, as it does when the watch could not start. FG2056 means the audit is incomplete. Check `reads.gaps` for missed folders or events. If fastgate could not build the input key, for example because it hit the ignored-entry limit, it still watches the checkout. It lists opens it cannot classify in `reads.unclassified` without suggesting config changes. These files may already count. `reads` in `--json` holds the files, the lines (each with its `file` and `section`) and `complete`.
- Exit 0 once the target ran under the watch, whatever it found; exit 2 for an unknown target.

## `fastgate init`

`fastgate init` writes the smallest config that runs the project's tests, in the current folder: `fastgate.toml`, one `.fastgate/boundaries/<name>.toml` per boundary with its targets, and a `.fastgate/.gitignore` for `local/`. It starts no project tool and never replaces a file. In a project that has a `fastgate.toml` it adds only a missing `.gitignore`, and exits 2 when nothing is missing. It also exits 2 when a boundary's file is there without a `fastgate.toml`. `fastgate init --print` prints every file below a line with its path, and writes nothing.

- It reads the manifests of Rust, Go, pytest, Vitest, Jest, Bun, CMake and .NET projects.
- It writes `[boundaries]` with `docs = "exclude"`, so the file says that docs do not count.
- It writes no rule, no lint or typecheck unit, no budget, no database, no step and no slow suite. Add them yourself.
- It names what it left out, with the reason, in its output and in the file's comments. It skips manifests below folders named `fixtures`, `__fixtures__`, `testdata`, `test-data`, `vendor` and `third_party` without naming them.
- A JS package's `test` script becomes a `vitest`, `jest` or `bun` target when it only calls that tool, after at most `eslint`, `oxlint`, `biome`, `prettier` or `tsc --noEmit`. Any other script becomes a `command` target that runs `<manager> run test` and is judged as one case.
- A JS workspace root with a `test` script of its own gets one target, and the packages below it get none.
- Review the generated `paths` and `uses` before committing. A manifest may omit shared fixtures and files a test opens at runtime.

## Other sections

| Section | What it does |
|---|---|
| `[general]` | `min-version`, `id`, `include`, `show-insights`, `tier`. Only the global config can set `check-updates` (default `true`): look once a day for a newer fastgate, and say so after a run and in the live view |
| `[test]` | `budget`, `fail-fast`, `parallel` |
| `[step.<name>]` | a preparation command that several targets `needs`, run once per run (§ Preparation steps) |
| `[selection]` | `ignore-untracked`: untracked paths that never count as changed |
| `[cache]` | `reuse` accepts `true`, `"whole"` or `false`. Only the global config can set `run-graph`: `"beside"` (default), `"off"`, or from 0.9.1 `"decide"` (`04_reuse.md` § The run graph). `git-ignore` and `default-excludes` do nothing any more (FG2032). See § The variables a test sees for `env-mode`, `pass-env` and `strip-session-env` |
| `[log]` | `enabled` (default `true`) writes `run.log` and `report.json` for every run; `false` stops that, but `--headless` writes them anyway. `dir` must lie below the `logs/` folder of fastgate's home, else the run does not start, so it cannot put logs in the project |
| `[external.<name>]` | a folder outside Git that targets read, as `root = "~/models"` with `targets = ["inference"]`. Each listed target never reuses a pass and is selected by every run over a change. `root` must exist as a folder when the config loads, else every command stops (FG2013), so a machine without it cannot load the project |
| `config-dir` | the folder of the machine settings instead of fastgate's home, for one checkout. It warns on every load (FG2028), the folder must hold a readable `fastgate.toml` (FG2027), and a `[reserve]` there has no effect (FG2029). Prefer `--config-dir` or `FASTGATE_CONFIG_DIR` in CI |
| `[beta]` | `intelligence.enabled` is reserved and changes nothing yet |
| `[vulnerabilities]` | what a known vulnerability does to a gate, and in the global config how the lists are kept (§ Known vulnerabilities) |
| `[retention]` | `max-pass-bytes` sets the space for stored passes across this project's worktrees. Only the global config can set `max-trace-bytes`, `history-days`, `cache-days` (`04_reuse.md` § Cleaning up), `old-builds-after-days`, `old-builds-keep` and `listed-runs`, the newest runs each live view document carries for its other pages; the Runs page lists every kept run in windows (default 1,000, 100 to 10,000; `06_queue-and-status.md`). `clean-old-builds = false` loads as `old-builds-after-days = 0`, with a warning that names the new key: `fastgate config migrate --global` rewrites it |
| `[merge]` | for `fastgate merge`: `into`, the branch that receives a merge; `version`, a command that sets the versions, with `{base}` for the receiving branch's commit; `after`, a command run once the merge landed, with `{commit}`, whose standard output the merge shows last. Each command is a list of words, not a shell line (`03_commands.md` § `fastgate merge`), as in the example below |
| `[gate]` | `without`: the rungs, `"lint"` or `"typecheck"`, that the project checks nothing in on purpose; `[gate.without-paths]`: per rung, the paths it leaves unchecked on purpose (§ Lint, format and typecheck units) |
| `[ram]`, `[reserve]` (global config only) | memory for Rust builds and the part of the machine fastgate never takes: `cpu`, `memory`, `memory-floor`, `disk-floor` (default `5%`, the free space that each output filesystem must have before a run starts. From 0.7.1 a run that has started goes on below it, but it starts no command on a disk with less free than the smallest of 1%, 512 MiB and `disk-floor` (FG8037). `0` turns both limits off), `starve-after` (default `10m`, how long a run waits before nothing new may pass it), `idle-cores` (`keep`, or `lend` for a run that is alone) and `priority` (`normal` or `low`, for all that a run starts). A project file that sets `[reserve]` stops with FG2038. One command can change `reserve.cpu`, `reserve.memory` and `reserve.memory-floor` with `--set` (`06_queue-and-status.md`) |
| `[resources]` (global config only) | `container-memory`, the memory reserved for each resource whose file sets no `memory` (`18_resources.md` § Memory) |
| `[db]` (global config only) | the size of the machine's test database servers (§ A fresh database for each case) |

```toml
# fastgate.toml
[merge]
into = "main"
version = ["scripts/set-version.sh", "{base}"]   # the project's own script; it leaves its edits unstaged
after = ["scripts/tag-landed.sh", "{commit}"]    # runs in the receiving branch's checkout once the branch landed; what it prints ends the merge's output
```

## Room for stored passes

To keep up to 1 GiB of passes for one project after pruning, put this in its `fastgate.toml`.

```toml
[retention]
max-pass-bytes = 1073741824
```

Use a whole number of bytes. The global config sets the default (512 MiB per project). The project overrides it and `fastgate.local.toml` wins over both. Check the value and its source with `fastgate config show --effective`.

All worktrees share one store. After reporting its result, a run that leaves the project over its limit removes the oldest passes until at most 90% of the limit is in use. Zero clears the project's passes after each run. A busy store waits for a later run. For manual cleanup, `fastgate cache prune` previews what would go and `fastgate cache prune --apply` applies the limit last recorded by a run or the current machine default.

## The variables a test sees

fastgate removes variables that belong to one terminal or login session, because they change nothing in a test but would make every session's pass different. A removed variable reaches neither the tests nor the tools. `fastgate check` hints which ones it removes now.

| Group | Removed |
|---|---|
| terminal and shell | `TERM`, `TERM_PROGRAM`, `COLORTERM`, `COLORFGBG`, `LS_COLORS`, `PAGER`, `LESS`, `SHLVL`, `PWD`, `OLDPWD`, and the variables of tmux, screen, Zellij and each terminal program |
| editor | the `VSCODE_*` variables of its terminal, and `TERMINAL_EMULATOR` |
| agent | `AI_AGENT`, `CLAUDECODE`, `CLAUDE_CODE_*`, `GEMINI_CLI`, `CODEX_SANDBOX`, `CODEX_THREAD_ID` and others that name one session, and the variables by which other agents, such as Cursor, Copilot, Amp and Goose, say that they are there. `AGENT` goes only when it names a known agent. `CODEX_HOME` and `CODEX_API_KEY` stay |
| desktop and login | `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`, `DBUS_SESSION_BUS_ADDRESS`, `SSH_AUTH_SOCK`, `SSH_CONNECTION`, `GPG_AGENT_INFO`, `XDG_SEAT`, `XDG_VTNR`, `XDG_SESSION_*` |
| systemd | what it sets for one start of a service, its service protocol and its pressure watch: `INVOCATION_ID`, `MANAGERPID`, `MANAGERPIDFDID`, `SYSTEMD_EXEC_PID`, `JOURNAL_STREAM`, `LISTEN_FDS`, `LISTEN_PID`, `LISTEN_PIDFDID`, `LISTEN_FDNAMES`, `NOTIFY_SOCKET`, `WATCHDOG_PID`, `WATCHDOG_USEC`, `MEMORY_PRESSURE_WATCH`, `MEMORY_PRESSURE_WRITE`, `CPU_PRESSURE_WATCH`, `CPU_PRESSURE_WRITE`, `IO_PRESSURE_WATCH` and `IO_PRESSURE_WRITE`. Its folder and hook variables, such as `STATE_DIRECTORY` or `EXIT_STATUS`, stay, because a test may read them |
| locale | on Linux and macOS, `LANG`, `LANGUAGE` and `LC_*`, replaced by one `LC_ALL`: `C.UTF-8`, else `en_US.UTF-8`, else `C` |
| git | every name `git rev-parse --local-env-vars` lists: `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY`, `GIT_PREFIX`, `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_COUNT` and the rest. A git hook, `git bisect run` or `git rebase --exec` sets them for the caller's repository, and a test's `git init` under an inherited `GIT_DIR` rewrites that repository's config. Steps lose them too, in either mode. `pass-env` does not keep them; a target or step that needs one sets it in its own `env`. fastgate's own git calls still read a hook's index |

| To | Write |
|---|---|
| keep a removed variable, such as `SSH_AUTH_SOCK` for a private Git fetch or `DISPLAY` for a headed browser | `pass-env` under `[cache]`: `pass-env = ["SSH_AUTH_SOCK"]`, exact names only. It refuses the shell's own `PWD`, `OLDPWD`, `SHLVL` and `_`, the service variables such as `INVOCATION_ID`, and fastgate's own `FASTGATE_*` |
| remove one more | `strip-session-env` under `[cache]`: `strip-session-env = ["PROJECT_SESSION_ID"]`, exact names only. It refuses the variables a run needs: `PATH`, `HOME`, `FASTGATE_*`, `FG_*`, `GIT_*`, `LD_*`, and `XDG_*` other than the `XDG_SESSION_*` names |
| pass only declared variables and those the tools need | `env-mode` under `[cache]`: `env-mode = "strict"`. The default, `"inherit"`, passes everything but the list above |
| set a variable for one target | `env` on the target. It always wins |

A variable in `pass-env` counts for reuse, so another value makes the target run again.

fastgate starts Cargo with `MISE_AUTO_INSTALL=0`, `MISE_NOT_FOUND_AUTO_INSTALL=0` and `RUSTUP_AUTO_INSTALL=0`, so a pinned toolchain is never installed. Cargo passes them on, so a Rust target's build scripts, rustdoc and doctests see them in either mode, whatever the shell sets. The test programs that fastgate starts itself, and every other runner's tests, do not get them.

The test programs that the built-in Rust runner starts itself also get the `[env]` table of the Cargo config files that apply, as Cargo would give them, with `force` and `relative`. A variable that the target's environment already sets wins unless `force = true`, and fastgate's own `FASTGATE_*` variables are never replaced. So do not copy `[env]` into a target's `env`: the copy wins and drifts from the Cargo config. The names of the variables that apply count in the pass key.

### Which Rust a run uses

The release that `rust-toolchain.toml` pins applies for the tests, the steps and every other Cargo call, whatever the shell chose with `RUSTUP_TOOLCHAIN`, a `rustup override` or mise. When the shell chose another, one FG6045 names both, if a selected target or one of its `parts` is a Rust target or has a `command` that starts with `cargo`. To test another release on purpose:

```toml
# .fastgate/boundaries/<name>.toml: one target on another release
[target.core-beta]
runner = "rust"
env = { RUSTUP_TOOLCHAIN = "beta" }
```

```toml
# fastgate.toml: the shell chooses for every target, as a CI matrix with RUSTUP_TOOLCHAIN=beta does
[cache]
pass-env = ["RUSTUP_TOOLCHAIN"]
```

- Without that `pass-env` line, every job of such a matrix tests the pinned release and is green for that one alone.
- A test that starts Cargo in a temporary folder finds no toolchain file there. In a shell that sets `RUSTUP_TOOLCHAIN`, as mise does, it still gets the pinned release, because fastgate puts that name in the variable. In a shell that sets none, rustup takes the machine's default, as without fastgate. Let the test copy `rust-toolchain.toml` into its folder to be sure in every shell.
- Cargo that a script or a step calls, such as `command = ["sh", "-c", "cargo test"]`, uses the pinned release too. When no other selected target calls Cargo directly, nothing says that the shell chose another.
- A pin is a release, such as `1.100` or `1.100.0`, or a channel of one day, such as `nightly-2026-12-01`. With `channel = "stable"` or no file, the shell chooses as before.
- A `wrap` such as `["mise", "exec", "--"]` can choose another Rust after fastgate has set the pinned one, so name the pinned release in the project's `.mise.toml` too. FG6045 tells of a `wrap` only when its own words name another release, as `env RUSTUP_TOOLCHAIN=1.99.1` does, or when the shell chose another. In any other shell nothing is said, whatever mise's global config names.
- A repository whose Rust targets do not all pin the same release keeps the shell's choice. FG6045 then names each target that another release built.
- Clippy and rustfmt always use the pinned release.
