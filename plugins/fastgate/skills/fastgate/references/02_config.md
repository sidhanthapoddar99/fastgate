# The config

A project's config is a folder of YAML files, `.fastgate/`, in its main folder. This page holds what is the same for all of them, the settings of the whole project and of the computer, and what counts for a pass. Each kind of file has a page of its own:

| File | Holds | Page |
|---|---|---|
| `.fastgate/fastgate.yaml` | the project's own settings. It must be there, may be empty, and marks the project's main folder | this one |
| `.fastgate/boundaries/<name>.yaml` | one part of the code with its lint, format, type check and tests | `20_boundaries.md` |
| `.fastgate/languages/<language>.yaml` | what holds for every boundary of one language, such as the test tool | `20_boundaries.md` § Languages |
| `.fastgate/recipes/<name>.yaml` | how to make files that a check needs, such as generated types | `21_recipes.md` |
| `.fastgate/resources/<name>.yaml` | services that stay on while tests run, such as a database | `18_resources.md` |
| `.fastgate/rules/<name>.yaml` | rules for folder contents and paths required by matching files | [Project rules](#project-rules) |
| `.fastgate/scripts/**` | scripts that the files above call. fastgate never reads them as config | |
| `.fastgate/skip.yaml` | tests that are skipped until a date | this one |
| `.fastgate/local/**` | checkout overrides, except for `rules/`. Git ignores them | this one |
| `.fastignore` | paths that count for no check. It stands in the main folder or below it, not in `.fastgate/` | this one |
| `~/.fastgate/fastgate.yaml` | the settings of this computer | this one |

If `fastgate run` stops with FG2043, check the folder first. For a project in `apps/shop`, run `fastgate --dir apps/shop check`. For a new project, preview the files with `fastgate init --print` in its main folder. The search for `.fastgate/fastgate.yaml` stops at the checkout root. A file in the computer's home cannot supply a missing project.

Most projects need `fastgate.yaml` and one or two boundaries. `fastgate init` writes them:

```yaml
# .fastgate/fastgate.yaml
min-version: 0.12.0
```

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: rust
```

That is enough for lint, format, type check and all tests of `services/api`. `20_boundaries.md` says which of these each language has. Add a line only where the project differs from the normal value. Every option stands once in `templates/complete/`, and `fastgate config explain <key>` names its normal value. Look there, and do not copy those files.

## Contents

- Rules for every file
- Which value wins
- `fastgate.yaml`
- The computer's settings
- What counts for a pass, and `.fastignore`
- Skip one test until a day
- Project rules
- Known vulnerabilities
- Leaked keys
- The variables that a check sees
- Which Rust a run uses
- `fastgate check`, and finding the files that a test reads
- `fastgate init`

## Rules for every file

- **A file is named after the thing.** `boundaries/api.yaml` is the boundary `api`, its group of tests `unit` is `api.unit`. `recipes/engine.yaml` with the block `wasm` is `engine.wasm`. `resources/database.yaml` with the service `postgres` is `database.postgres`.
- **No other file.** A misspelled folder, `api.yml`, or a file that lies one folder too deep is an error, because it would silently count for nothing. Hidden files (such as `.gitignore`), editor backups ending in `~`, and `README.md` are left alone.
- **Paths start at the project's main folder**, in every file, also when a `root` says where the commands start. They are globs: `*` stays in one folder, `**` crosses folders. In `paths`, `files`, `reads` and `writes` a folder means everything below it: `apps/web`, `apps/web/` and `apps/web/**` say the same, also behind a `!`.
- **The order of a list of paths counts, and the last match wins**, as in `.gitignore`. A line with `!` leaves files out, and a later line takes some back.
- **A command is a list of words**, the program first: `[bun, run, build]`. No shell reads it. For a pipe or a variable, call a script, or `[sh, -c, "…"]`.
- **`run` takes one command, or a list of commands** that run in order. When one fails, the later ones do not run.
- **`args` and `flags` are two things.** `flags` is a list of more words for a tool. `args` is a map of values for `{name}`.
- **Commit shared files for the team.** Your own runs can reuse a pass before the commit. FG2059 warns when Git ignores one of them.

### `{name}` in a text

`{NAME}` takes a value of `args`, `request` or `env` of the same file, and in a group of tests also a name that one of its services exports. `{project}` is the full path of the checkout, in `env`, `args`, `run` and the `flags` of tests. It never counts for a pass, so all worktrees share passes.

- **Write quotes around it:** `env: { URL: "http://127.0.0.1:{PORT}" }`. Without them, `{seed}` alone is a map in YAML, and the error says so.
- `{{` and `}}` are braces. Docker's `{{.Id}}` is `"{{{{.Id}}}}"`.
- An unknown name is an error when the config loads.
- `$NAME` is only for scripts. fastgate does not fill it in.

### `limit` and `case-limit`

| Word | Limits | Normal | Past it |
|---|---|---|---|
| `case-limit` | one single test | `30s` | a pass warns with FG6011 and can be reused. An individual case timeout still stops the program at three times the limit |
| `limit` | one whole check, one block of a recipe, or the commands of a service | `60m` | it is stopped, exit 3, because it has no result |

A time is whole numbers with `h`, `m`, `s` and `ms`, such as `1m30s`. `case-limit` may also stand in the file of a language, because Rust tests may need minutes where Python needs seconds. The order is `checks`, language, boundary, group. A `custom` command has a `case-limit` only with `report`, `each` or a `case-limit` of its own. Tell the user when you raise one, because a higher limit lets a hanging test run longer.

### `reuse`

`true` keeps the pass of each test and of each check. `whole` keeps only whole checks: when anything that a group reads changes, all its tests run. `false` runs it every time. In a recipe and a service only `true` and `false`. `04_reuse.md` says what a pass counts.

## Which value wins

From weak to strong. One setting is decided at a time, not one file:

1. the normal value;
2. `~/.fastgate/`, this computer;
3. `.fastgate/fastgate.yaml` and `.fastgate/languages/`;
4. `.fastgate/local/`, one person in one checkout;
5. the boundary, then its group of tests;
6. a variable such as `FASTGATE_CASE_LIMIT`, then a flag such as `--case-limit 5s` or `--set checks.case-limit=5s`.

A list is replaced as a whole, and `env` and `args` are merged by their names. Three lists are different: `recipes`, `resources` and `reads` of a group are **added** to those at the top of its boundary.

- `fastgate config show` lists every value that is set, with its file and line; `--effective` also lists built-in defaults and inherited values. `fastgate config explain api.unit.case-limit` says which file won, and what lost. `fastgate config explain <key>` says what a key means.
- `fastgate config schema` prints the JSON Schema of `fastgate.yaml`. `--boundary`, `--recipe`, `--resource`, `--rules`, `--skip`, `--home` and `--language <name>` print the others.
- `--set` takes the words of the files with dots: `checks.case-limit`, `reserve.cpu`, `api.unit.case-limit`. Of the computer's settings it takes only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor`, for that one command.
- `--config-dir <folder>` or `FASTGATE_CONFIG_DIR` names another folder for the computer's settings.

`.fastgate/local/` may hold a `fastgate.yaml`, `languages/`, and so on: only what this person wants different here. `fastgate init` writes the `.gitignore` for it. What stands there can make a check green for one person only, so prefer the shared files.

## `fastgate.yaml`

| Key | Meaning |
|---|---|
| `min-version` | the oldest fastgate that may read this config. It is read before every other key, so an older one says which version to install (FG2035). Raise it when you use a key of a newer release, and to at least 0.12.0 when CI, a hook or a script counts on `fastgate run` checking everything |
| `id` | the project's name in fastgate's home. Normal: its Git folder, which all worktrees share |
| `checks` | the normal values for every check, below |
| `gate` | `without: [lint, typecheck]`: this project has no such check, on purpose. Without it a run goes on too, and names the code that no tool looked at. It is an error when a boundary has such a check |
| `merge` | for `fastgate merge`: `into`, the branch that takes the work; `version`, a command that sets the versions; `after`, a command once the merge landed. `03_commands.md` § `fastgate merge` |
| `vulnerabilities` | § Known vulnerabilities |
| `secrets` | § Leaked keys |
| `strict` | `[unowned-code]`: a changed or new file that belongs to no boundary makes the run red, and the run names it. Put it in a boundary, or in `.fastignore`. Documents don't count, nor does a file only for Git or an editor, such as `.editorconfig`. A file that every test counts, such as `.gitignore` or a lock file at the top, needs no boundary |

`checks` holds for lint, format, type check, every test and `custom`. A boundary or a group writes one of these again only for an exception:

| Key | Normal | Meaning |
|---|---|---|
| `limit`, `case-limit` | `60m`, `30s` | § `limit` and `case-limit` |
| `parallel` | `true` | tests and tools may use several threads. `false` runs tests one after another. A `custom` says it itself, or the top of its boundary does |
| `fail-fast` | `true` | stop after the first red test |
| `reuse` | `true` | § `reuse` |
| `wrap` | none | words that go before tests, `custom`, recipes and services, such as `[mise, exec, --]`, not before fastgate's own lint, format and type check. `wrap: []` in a boundary, group or `custom` leaves it out there |
| `env` | none | variables for tests and `custom`, not for fastgate's own lint, format and type check, recipes or services |
| `variables` | | what the checks see of your shell, § The variables that a check sees |
| `data-names` | none | by the path of a script, names in it that are data and no program: `scripts/copy.ts: [build]` |

A `wrap` starts around each program, so it must be quick, stay in its folder and start whatever follows it. Never start a service in it.

### Warnings

No key switches a warning off. Every run shows the open warnings until the cause is gone, or until the user ignores one by its ID or its code: `19_analyze.md` § Ignore a warning. The ignored ones stand in `.fastgate/ignored.yaml`, which belongs in Git. No check reads that file, so a new line in it starts no test again.

An older config can still have `quiet`. It is an error now. Remove it, show the user which warnings it hid, and ask which of them stay ignored. Then ignore each by its code:

| Word in `quiet` | Code | The warning |
|---|---|---|
| `outside-boundaries` | FG2044 | fastgate was started in a folder that no boundary owns |
| `other-boundary` | FG2045 | the run checks only other boundaries than this folder's |
| `project-dir-check` | FG2044, FG2045 | both of these |
| `unowned-code` | FG2046 | a code file belongs to no boundary. Mostly a path is missing |
| `tracked-ignored` | FG2049 | Git tracks a file below a folder `docs`, such as `docs/api.json`, and fastgate leaves it out. If a test reads it, name it in `reads` |
| `ignored-read` | FG2048 | a test opened a file that Git ignores and that nothing names |
| `unwatched-folder` | FG2051 | some ignored files could not be watched while a test ran |
| `runtime-watch` | FG2052 | this computer can't show which ignored files a test opens. Only Linux can |
| `force-include` | none | nothing. The word had no warning |

## The computer's settings

If fastgate warns about an old settings file beside `fastgate.yaml`, keep that file until every project uses a version that reads the YAML settings.

`~/.fastgate/fastgate.yaml` (or `fastgate.yaml` in `$FASTGATE_HOME`) belongs to the user, so ask before you edit it. A key that this version does not know is only a warning there, because every installed version reads the file. A setting that can change a result, such as the version of a tool, is an error there: a check would be green on one computer and red on another.

| Key | Meaning |
|---|---|
| `checks` | `limit`, `case-limit`, `parallel` and `fail-fast` for all projects. The project's own value wins |
| `check-updates`, `show-insights` | look once a day for a newer fastgate; show hints after a run. Both `true` |
| `ask-to-report` | say at the end of each run that shows a fault of fastgate itself whether it was reported, with the commands to report it. Normally `true`. `11_report.md` |
| `reserve` | what stays free for other programs: `cpu`, `memory`, `memory-floor`, `disk-floor` (normal `5%` of the disk, and never more than 40 GiB; a value that stands there counts as written), `starve-after` (normal `10m`: who waited this long can't be overtaken), `idle-cores` (`keep`, or `lend` to a run that is alone), `priority` (`normal`, `low`). `06_queue-and-status.md` |
| `ram` | `budget` sets the RAM cache limit for all checkouts (off by default). `empty-after` sets the idle time per checkout. Use a positive duration or `never`. Example `ram: { budget: 8GiB, empty-after: 4h }` uses the default delay. |
| `retention` | `max-pass-bytes` (512 MiB for each project), `max-trace-bytes`, `history-days` (`90`), `cache-days` (`30`), `checkout-builds` (`40GiB` per folder, `0` or `never` disables the limit), `old-builds-after-days` (`2`; `0` never), `old-builds-keep` (`8`), `listed-runs` (`1000`). `04_reuse.md` § Cleaning up |
| `log` | `enabled`, and `dir` below the home's `logs/` |
| `vulnerabilities` | `enabled`, `refresh-days`, `npm-malware`, § Known vulnerabilities |
| `resources` | `container-memory` sets the base hard limit and reserves that full amount. When unset, a measurable local service starts on Linux with a quarter of the machine's memory (3 GiB to 6 GiB) as its hard limit while the queue reserves 3 GiB until ten runs teach it a smaller reservation; every other service starts at 3 GiB for both |

`~/.fastgate/languages/rust.yaml` takes `target-dir` and `share-builds`, and no other language has a file there.

A step may declare `ram-folder: { variable: BUILD_ROOT }` when its `env` sets `BUILD_ROOT` to a disposable build directory. See `21_recipes.md` for the full example. It shares the machine’s RAM cache limit.

## What counts for a pass, and `.fastignore`

A check counts the files of its boundary, those of the boundaries in `uses`, its `reads`, the settings that it uses, the tools, and what its recipes and services count. An edit to one of them runs it again. An edit elsewhere does not. `04_reuse.md` has the details and says why a check runs every time.

fastgate leaves these out by itself:

- **docs:** Markdown, README, LICENSE and CHANGELOG, and in a folder named `docs` every file that is neither code nor a project file such as `package.json`, also when Git tracks them;
- **what Git does not track** in dependency folders such as `node_modules` and `.venv`, build output such as `target`, `dist` and `build`, tool caches, reports and logs.

A file that Git tracks counts, also in such a folder. A doc that Rust or C code includes in the program counts by itself.

**A doc below `paths` does not count, and a doc in `reads` does.** This is the most common way to a wrong pass: a test opens a Markdown file or a picture in `docs/`, someone edits it, and the old pass still answers. `reads` counts everything that it names, also with a glob:

```yaml
# .fastgate/boundaries/site.yaml
paths: [site/**, docs/**]           # an edit to docs/guide.md runs nothing
language: typescript
test:
  links:                            # opens every page and follows its links
    files: [site/tests/links.test.ts]
    reads: [docs/**]                # now an edit to docs/guide.md runs this group
```

- Write `reads` when some checks open the doc. Write a `!` line in `.fastignore` when it shall count wherever `paths` holds it.
- Write the full name of a file that Git ignores into `reads`. A glob reaches no such file for a recipe or a service, and for a check none in a folder that a tool fills, such as `.venv`, `node_modules` or `target`.

`.fastignore` changes what counts for every check. It has Git's own syntax: a line leaves files out, and a line with `!` takes some in, also docs:

```gitignore
# .fastignore in the main folder
/logs/
*.scratch
/services/api/recorded/*
!/services/api/recorded/schema.json
!/crates/*/README.md
```

- `/logs/` is only the folder at the top. A bare `logs` also hides `bench-data/logs/`.
- Git can't take back a file below a folder that is left out. So write `/recorded/*` and not `/recorded/` when one file in it counts.
- A deeper `.fastignore` wins for its folder. A `!` line on a file that Git ignores makes fastgate look at it in every run over a change, so name it as exactly as you can.
- Name each new line in your reply, because it can hide a file that a test reads. Leave files out for one boundary with `!` under its `paths`.

These count for every check: lockfiles and the files that pin tools, such as `rust-toolchain.toml` and `.mise.toml`, in the main folder or above it; `.gitignore`, `.gitattributes` and `.gitmodules` in any folder; and each tracked `.env` file, which fastgate never opens. Take one out with a line in `.fastignore`.

## Skip one test until a day

Ask the user first, because a skipped test proves nothing.

```yaml
# .fastgate/skip.yaml
- case: tests/test_pay.py test_refund   # the whole name, as fastgate prints it
  check: api.unit                       # not needed when the project has one group
  reason: the bank's test server is down
  until: 2027-03-01                     # from this day it runs again, at 00:00 UTC
  owner: payments                       # who brings it back; not needed
```

- Every run says which test it left out, and why. After the day the test runs again, and FG2042 warns until the entry is gone.
- FG6039 warns when no test has that name, such as after a rename.
- This works for Rust, pytest, CTest, and a `custom` with `each`. Elsewhere it is an error (FG2041): with the user's yes, skip the test in its own code there.
- `--case` with the name runs it all the same.

## Project rules

Prefer a compiler or linter setting when it can enforce the requirement.
Use `fastgate inspect` for file and folder conventions the project spells out.
It checks the rules you write. It does not judge source code.

Suppose `AGENTS.md` says “Each crate under `apps/` keeps a `clippy.toml`
beside its `Cargo.toml`.” Use the manifest to find each crate, then name
the file that must sit beside it. Give the rule a unique name and a `why`.

```yaml
# .fastgate/rules/crates.yaml
limits-in-each-crate:
  why: our crates use stricter limits than Clippy's defaults
  for-each: { file: "apps/**/Cargo.toml" }
  needs: [./clippy.toml]
  except:
    - path: apps/**/vendor/**
      reason: outside code, kept as published
```

For `apps/ember/crates/tally/Cargo.toml` the rule requires
`apps/ember/crates/tally/clippy.toml`. In `needs`, `./` starts in the
matched file's folder at any depth. Other required paths start at the
project root. Use `./` only in `needs`. Parent steps such as `../` are
refused. With only `file`, `for-each` checks each match once without
opening it. That includes workspace manifests if their paths match.

To use data inside the file, give **both** `value` and `reads`. The dotted
key selects a string or a list of strings in a JSON, TOML or YAML file.
The pattern in `reads` captures names for `needs`. For example, a catalog
entry containing `{"widget":{"id":"glow-dial"}}` in `catalog/west/panel.json`
requires `catalog/west/glow-dial.md` and `widgets/glow-dial/src/` here.

```yaml
# .fastgate/rules/widgets.yaml
widget-files:
  level: fail
  why: Each catalog entry needs a guide and an implementation.
  for-each: { file: "catalog/**/*.json", value: widget.id, reads: "<widget>" }
  needs: ["./<widget>.md", "widgets/<widget>/src/"]

widget-layout:
  why: We publish each widget folder as a package.
  folder: widgets/*/
  holds-only: [src/, tests/, README.md]
  instead: Put demos in the examples folder.
```

- Pair `folder` with `holds-only` to list the direct children allowed or
  `holds-never` to list forbidden ones. A trailing slash denotes a directory.
  Use `needs` when a file or folder must exist.
- Put one or more rules in each `.fastgate/rules/<name>.yaml`. Names must be
  unique across files. Use `instead` to suggest a repair. Each `except`
  entry needs a project-relative `path` and a `reason`. Unused exceptions
  produce findings.
- Every saved rule runs in `fastgate inspect` and in a `fastgate run` that takes `checks` whole. The default
  `level` is `hint`. Use `level: fail` to make the run red on a violation.
  **A rule that matches nothing always fails**, even at `hint`. Check the
  number of places reported before you trust a pattern.

Use `fastgate config schema --rules` for the file format. See
[the inspect command](03_commands.md#fastgate-inspect) for coverage and exits.

## Known vulnerabilities

fastgate looks up the packages of every lockfile and the steps of GitHub's workflows without any setting (`03_commands.md` § `fastgate vulnerabilities`). This makes a finding turn a full run red:

```yaml
# .fastgate/fastgate.yaml
vulnerabilities:
  fail-on: high                 # low, medium, high, critical; normal: none, only a line
  exclude: [examples/**]        # lockfiles, CI files, and manifests without a lockfile, that don't count
  development: false            # packages that only development needs don't stop it
  accept:
    - id: GHSA-xvch-5gv4-984h   # any ID of the finding, such as its CVE number
      package: minimist
      reason: only the build script reads it, with our own words
      until: 2027-03-01
```

- With `fail-on` a full run exits 1 for a finding as bad or worse, and 3 for what could not be checked: a list that was never read here, a manifest without a lockfile, a finding without a severity.
- A step with a loose version, such as `@v4`, turns the run red only when every version that it stands for is affected. When only some are, the line names it and the run goes on.
- A computer or a CI cache from before fastgate knew CI steps has no list of them yet, so the first run with `fail-on` exits 3. `fastgate vulnerabilities refresh` brings it with the others, 0.1 MB.
- Ask the user before you accept a finding or widen `exclude`, because the risk is theirs.
- `development: false` trusts the lockfile. Cargo, Go, NuGet, yarn and `requirements.txt` do not say what only development needs, so there every finding counts.

Take these steps in this order, because a full run exits 3 while anything is unknown:

1. `fastgate vulnerabilities refresh`, then `fastgate vulnerabilities`. Read each finding and each line under "Not known".
2. Raise the packages that have a fix, and run the tests. Commit a missing lockfile, or list the manifest in `exclude` when nothing there is installed.
3. Ask the user which of the rest to accept, and until when.
4. Add `fail-on`. `fastgate vulnerabilities` must exit 0.
5. In CI, refresh before the run and keep the lists between jobs (`09_wiring.md` § In CI).
6. Take out the project's own `cargo audit`, `npm audit`, `bun audit` or `pip-audit`, because it asks the same lists.

On the computer, `vulnerabilities.enabled: false` looks up nothing, `refresh-days` (0 to 30, normal 1) says how old a list may be, and `npm-malware: true` also keeps npm's history of malicious packages.

## Leaked keys

Try `fastgate secrets --base main` before the first push. Start with `hint` to see which findings count. Once everyone who runs fastgate there has Betterleaks 2, use `fail` to turn the run red for a leaked key or an incomplete check.

```yaml
# .fastgate/fastgate.yaml
secrets:
  level: hint
  sure: high
  exclude: [tests/fixtures/**]
  accept:
    - fingerprint: 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08
      reason: a made-up value in the parser tests
      until: 2027-03-01
```

- Only the shared `.fastgate/fastgate.yaml` can set `secrets`. The home, `.fastgate/local/` and `--set` cannot override it.
- `level` defaults to `off`, so no run starts the check. A check by hand still runs. `hint` adds a line to a full run and leaves its exit alone. With `fail`, a finding exits 1 and an incomplete check exits 3. A run that takes only some checks, by a name or `--only`, does not start it.
- With `level: hint`, every full run also tells you when Betterleaks is missing.
- `sure` sets the least confidence that counts. It takes `high` (the default), `medium` or `low`. By default, the check finds keys with a shape of their own, not passwords. `fastgate secrets --all` lists the less certain ones, among them some passwords.
- `exclude` leaves out findings by path, using globs from the project root. Prefer a narrow `accept` for a false alarm. Use the reported `fingerprint` (64 lowercase hex digits) and a nonempty `reason`. Never paste a key into the file. An accepted finding stays visible. With an optional `until`, it counts again at midnight UTC at the start of that day.
- Ask the user before accepting a finding or excluding a path. `03_commands.md` § `fastgate secrets` explains how to handle an exposed key.

## The variables that a check sees

fastgate takes away the variables of one terminal or login session, because they change nothing in a test and would make every session's pass different: those of the terminal and the shell, the editor, a coding agent, the desktop and the login (`DISPLAY`, `SSH_AUTH_SOCK`), systemd, and all of Git's own such as `GIT_DIR`. The language is set to one `LC_ALL`, `C.UTF-8` where it exists. `fastgate check` says which ones it takes away now.

| To | Write under `checks` |
|---|---|
| keep one that is taken away, or hand one on to recipes and services | `variables: { keep: [SSH_AUTH_SOCK] }`, exact names. At the top of a boundary it holds for its tests and `custom` only |
| take away one more | `variables: { remove: [MY_SESSION] }`. At the top of a boundary it holds for its tests and `custom` only |
| hand on only what is named and what the tools need | `variables: { mode: strict }`; normal: `inherit` |
| set one | `env`, here or in a boundary or a group. It wins over your shell, and the nearest one wins. What a service exports stands between the boundary and the group (`18_resources.md` § Values and variables) |

- In both modes, fastgate removes session and tool call IDs and agent settings folders such as `CODEX_HOME`, `CODEX_SQLITE_HOME` and `CLAUDE_CONFIG_DIR`. A Codex upgrade or a change to `CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS` costs no pass because fastgate removes both `CODEX_VERSION` and that flag for any value. It also removes exact shell defaults when it recognises the agent that set them, such as Codex's `GIT_PAGER=cat` and Claude Code's `GIT_EDITOR=true`. With the normal `inherit` mode, a different value such as `GIT_EDITOR=vim` reaches the check and counts for its pass. A plain shell keeps its own editor and Git pager.
- If a check depends on a setting that fastgate removes, use `checks: { variables: { keep: [GIT_PAGER, CODEX_HOME] } }`. To pass only named settings and the variables tools need, use `checks: { variables: { mode: strict, keep: [BUILD_MODE] } }`. Both examples apply to tests, custom checks and native lint, format and type checks.
- A name in `keep` counts for a pass, so another value runs the check again. `keep` does not take `PWD`, `SHLVL`, `FASTGATE_*` and the like, and `remove` not `PATH`, `HOME`, `GIT_*` and what a run needs.
- From 0.12.2, when shells add different tool folders, use `checks: { path: { remove: [/opt/unused/bin] } }` only for an absolute folder that nothing in this project needs. `checks.path.remove` removes matching entries from the inherited `PATH` before fastgate looks up tools, checks passes or starts lint, type checks, tests, custom checks, recipes and services. A shared config can list Unix and Windows folders together, as in `remove: [/opt/unused/bin, 'C:/extra']`. Trailing separators do not matter. Windows also ignores case and accepts either slash. Keep at least one usable folder. Check that the remaining tools are the ones you intend to run.
- A `PATH` that the project sets itself still wins and counts in the pass. A wrapper can change it again.
- **Recipes and services see less:** `PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_*`, `TZ`, the names in `checks.variables.keep`, and their own `env`. So no `DATABASE_URL` of your shell can lead them to a real database.
- Leave Cargo's `[env]` table where it is. Rust tests get it as from `cargo test`.
- fastgate never opens a `.env` file. A program that a test starts may do so, and then its values reach the test unseen. Set `env` in place of it.

## Which Rust a run uses

The release that `rust-toolchain.toml` pins, whatever the shell chose with `RUSTUP_TOOLCHAIN` or mise. FG6045 names both when they differ. Without an exact release there, the one runs that Cargo would take, and after `rustup update` the checks run again. Pin one all the same, because another release of Clippy finds other things. To test another one on purpose, set `env: { RUSTUP_TOOLCHAIN: beta }` in a group of tests. To let the shell choose for all, as a CI matrix does, write `keep: [RUSTUP_TOOLCHAIN]`. A `wrap` such as `mise exec --` can choose another one after fastgate has set it, so name the same release in `.mise.toml`.

## `fastgate check`

It checks every file, key, name and glob, and compares them with the files that Git tracks, so `git add` a new file first. It exits 2 for an error, and 0 for warnings alone.

| Code | Means | Do |
|---|---|---|
| FG4014 | a positive glob in `reads` matches no file (`!` lines never warn) | correct it |
| FG9018 | a type check stays on `tsc`, and why | `20_boundaries.md` § TypeScript and JavaScript |

It also names each boundary that has no lint, format or type check, with the tool that is missing.

### Find the files that a test reads

A test may open a file that neither its boundary nor `reads` names. Then an edit to that file changes nothing for fastgate, and an old pass still counts. This finds such files:

```sh
fastgate check --reads api.unit
```

It runs the group once under a watch of the whole checkout, and prints the lines to add: a `reads` for the group, or a `!` line for `.fastignore` when the file is a doc.

- Add the lines that you agree with, and commit them. The kernel does not say which program opened a file, so a file that another program read meanwhile may be in the list.
- It needs Linux, and exits 3 with FG2055 elsewhere. FG2056 means that the watch missed something, which `reads.gaps` in `--json` names.
- If a build cleans and recreates its output, declare the whole folder, for example `writes: [web/out/**]`. The audit can then verify the cleanup by name. A pattern such as `web/out/*.js` only covers some files. Removing the folder can still give FG2056.
- For a file that a recipe or a service opens, add it to their own `reads`.

## `fastgate init`

`fastgate init` writes `.fastgate/fastgate.yaml` with `min-version`, a boundary with `paths` and `language` for each part that it finds, and the `.gitignore` for `local/`. It starts no tool and never writes over a file. `fastgate init --print` shows the files and writes nothing.

- It finds Rust, Go, pytest, Vitest, Jest, Bun, CMake and .NET projects by their manifests. It names what it left out, and why.
- It sets `min-version` to the oldest config version this release reads unchanged. For example, after `fastgate init`, `fastgate check --json` shows the same `versions.written_for` and `versions.reads_from`. An existing project file keeps its own value.
- It writes no recipe, no service, no `custom` and no limit. `05_setup.md` says what to add.
- Read `paths` and `uses` before you commit, because a manifest does not name shared fixtures.
