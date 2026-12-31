# Static checks: the checks that read code and never run it

This page owns which static checks a project runs, the rules a project's own check must keep, the linters and their thresholds, layer rules, and git hooks. `03_commands.md` § `fastgate gate` owns the rungs and their verdicts. `20_boundaries.md` § Lint, format and type check and § Your own commands: `custom` hold their options.

## The floor and the rest

Every project runs the gate's four rungs from its first commit: lint, typecheck, test and check. Each costs seconds and catches the cheapest kind of bug when it is typed. Every other check joins when its trigger below fires, on the user's word, because a young project pays for each one on every change. Recommend one with its reason. Do not add it unasked. A check leaves the same way, on the user's word, when it costs more than it catches. A check, hook or suite the project never added is no finding in a review, because its absence is the user's choice.

| Check | Industry name | Where it runs | When it joins |
|---|---|---|---|
| Formatting | Code formatting | comes by itself, on the lint rung | the first commit |
| Style and correctness | Linting, static analysis | comes by itself when the project has the tool | the first commit |
| Complexity threshold | Cyclomatic and cognitive complexity | a rule in the linter's config (§ Linters) | the first commit |
| Layer and import boundaries | Architecture tests, fitness functions | a rule in a linter's config (§ Layer rules are lint config) | the second app |
| Type checking | Static typing | comes by itself when the project has the tool | the first commit |
| The repository's own contract: layout, settings, the brief | Repo lint, policy as code | a `custom` with `type: check` that runs the repository's own check script | the first commit |
| Dead code, unused exports and dependencies | Dead-code detection | a `custom` with `type: check` and `when: asked` (§ Dead code) | the first dead-code cleanup |
| Security patterns in source | SAST | the same | the first external user or deploy |
| Known-vulnerable dependencies | SCA, vulnerability scanning | `fastgate vulnerabilities`, which every project has without any setting (§ Known vulnerabilities) | the first commit |
| Leaked keys | Secret scanning | `fastgate secrets` for the change, an optional `custom` for the whole history | before the first push |
| Copy-pasted code | Clone detection | a `custom` with `type: check` and `when: asked` (§ Copied code) | a refactor round |
| Images and bundles build | Build verification | a `custom` with `type: check` | the first image or bundle |

The `templates/apps-stack/` example includes checks for dead code, security, leaked keys and copied code (`repo.knip`, `api.deptry`, `api.bandit`, `repo.history`, `repo.clones`). The `templates/bun-web/` example includes a build check (`web.build`). Copy the ones that the project needs and pin each tool when its check joins. For Go, add `govulncheck ./...`. § Dead code names the tool of each language.

A check with `when: asked` runs only when named, as in `fastgate run repo.knip repo.clones`, so the gate stays fast. Run these when a stage closes, or when a change touched their subject, such as a new dependency. A check that reports zero on every run is one people stop reading, so keep the slow and rarely useful ones out of the gate.

Give a scanner whose answer depends on a database outside the repository, such as `govulncheck`, `reuse: false`: an advisory changes without a commit, so a stored pass could hide a new one. A gate with nothing else to run still answers from the scanner's green run in a gate of the last 24 hours, so run the scanner by name before a release (`04_reuse.md` § A gate with nothing else to run). A dead-code census and a clone count depend only on the files, so give them `reads` and they keep their pass.

## Dead code

Take the language's own tool. It knows which name means what, and a search by names doesn't: unused code often has a common name such as `is_empty`, and every other `is_empty` looks like a use.

| Language | Finds dead code | How it joins the gate |
|---|---|---|
| Rust | the compiler's `dead_code`, through Clippy | It comes by itself on the lint rung. It says nothing about a `pub` item of a library crate, even when no other crate uses it. So write `pub(crate)` wherever no other crate needs the item. `cargo udeps --workspace --all-targets` finds unused packages, as a `custom` with a pinned nightly toolchain |
| TypeScript | Knip: files, exports and packages | `repo.knip` in `templates/apps-stack/` |
| Python | Ruff's `F401` and `F841`: imports and variables. Vulture: functions, classes and methods. deptry: packages | Ruff comes by itself. Vulture is a `custom` as below, and deptry is `api.deptry` in `templates/apps-stack/` |
| Go | staticcheck's `U1000`, which is `unused` in golangci-lint: names that start with a small letter. `deadcode`: every function that no `main` reaches | `unused` comes with the golangci-lint check (§ Linters). `deadcode` is a `custom` as below |

```yaml
# In the boundary whose `paths` hold the code. Pin each tool in the project's tool file.
custom:
  vulture:
    description: Python code that nothing uses
    type: check
    run: [.venv/bin/vulture, app, vulture_uses.py]
    reads: []
    when: asked
  deadcode:                         # it exits 0 even when it finds something, so the output decides
    description: Go functions that no program reaches
    type: check
    run: [sh, -c, 'found=$(deadcode ./...) || exit 1; [ -z "$found" ] || { echo "$found"; exit 1; }']
    reads: []
    when: asked
```

- **Vulture** can't see what a framework calls, such as a route or a fixture. List those names once in `vulture_uses.py`: `vulture app --make-whitelist` writes a first version. Read it before you keep it, because it holds the dead code too.
- **`deadcode`** needs at least one `main` package, so it fits a program and not a library. It counts a function that only tests call as dead. With `-test`, it counts the tests as programs.

## Copied code

`repo.clones` in `templates/apps-stack/` runs jscpd. Its list is something to read and no verdict, because some copies are meant, such as two versions of one interface side by side.

- **Start with the biggest copies:** `--min-tokens=175`. In a large project the template's 70 gives hundreds of finds, and 175 about a tenth of them. A little more than half of those are worth a fix. Go down to 70 when you clean up one part of the project, and name that part instead of `apps`.
- **Ask of each find:** do both places make the same decision, and must a change in one reach the other? Then let them share it. A list of fields, a list of arguments or a registration looks copied and decides nothing, so leave it.
- **jscpd exits 0 even when it finds copies.** Read its list, because a green `repo.clones` doesn't mean that there are none. To stop only new copies, jscpd 5 has `--baseline-from-ref origin/main --fail-on-new-clones`. That compares with a branch and not only with files, so give the check `reuse: false`. The same edit in both places of an old copy counts as a new one, so make them share it then.

## Known vulnerabilities

`fastgate vulnerabilities` needs no setting and no tool: it reads the lockfiles and the steps of GitHub's workflows itself (`03_commands.md` § `fastgate vulnerabilities`). Its lists are OSV's, the same records `cargo audit`, `npm audit` and `pip-audit` show, so add none of those beside it. Keep a project's own scanner only for what fastgate does not look at:

- Go's standard library, because `go.mod` does not name the Go that builds. `govulncheck` sees it, and also says whether the code calls the function.
- Packages from Git, a folder or a private registry, because no public list names them.
- npm's history of malicious packages, which is off by default.
- Container images in Dockerfiles, Compose and CI files, copied libraries, submodules and the files of other CI systems. fastgate only counts these, under "Not checked".
- Images in Kubernetes, Helm and dev container files, and packages that a script or a `Dockerfile` installs by name, such as `npm install -g` or `apt-get install`. fastgate doesn't count these either, so look for them yourself when somebody asks what the project takes from outside.
- A manifest without a lockfile, and a lockfile fastgate cannot read, such as `bun.lockb` or `Pipfile.lock`. It calls these unknown, so the user can commit or convert the lockfile.

It says that a version is affected, never that the project calls the vulnerable code. Read the advisory before you call a finding urgent.

**An image** needs a scanner that knows each Linux system's packages. When the user wants one, add Grype as a check that runs only when asked, for the image that the project builds or starts:

```yaml
# .fastgate/boundaries/images.yaml
paths: [Dockerfile]
custom:
  known-bad:
    type: check
    when: asked                 # fastgate run images.known-bad
    run: [grype, "app:latest", --only-fixed, --fail-on, high]
    reuse: false                # the list changes while the files stay the same
```

- Pin Grype with the project's other tools, such as `grype = "0.124.0"` in `.mise.toml`. Ask before you install it. It fetches its whole list and compares on the machine, so no package name leaves it.
- Build or pull the image first, because Grype looks at a finished image and not at the `Dockerfile`.
- `--only-fixed` leaves out what has no fix yet, which in most images is the longest part of the list. The usual repair is a newer base image.
- Green says little about a system that is out of support, such as Alpine 3.14, because its list gets no new entries. Grype only adds a note with "EOL distro" to its output, which a green run doesn't show. So run the same `grype` command once by hand and read its last line.
- Grype's list takes about 4 GB in `~/.cache/grype`. Say so before the first run.

## Leaked keys

Use `fastgate secrets` to check a change before it leaves the computer. By default, the check finds keys with a shape of their own, not passwords. `fastgate secrets --all` also lists less certain findings, including some passwords. A match that looks like a placeholder, a certificate or part of a checksum counts against the gate only with `sure: low` and `level: fail`. Every answer still names its place.

Nothing leaves the machine during the check. With Betterleaks 2 installed on every machine that runs the gate, set `secrets: { level: fail }` in the shared `.fastgate/fastgate.yaml` to require it. See `02_config.md` § Leaked keys for a trial with hints.

The check reads added lines, untracked files Git would add and the branch's own commits. It sees changes made by a merge commit itself only where they remain in the working tree. The history check skips merge diffs. Commit messages include merges, empty commits and commits that changed only files outside the project folder.

The check skips binary files, untracked files over 10 MB and symbolic links to other files. fastgate compares how many bytes it sent with how many Betterleaks read. For each file Betterleaks left out, fastgate tries again under a plain name. It lists any files Betterleaks still could not read in `secrets.left_out`. If the missing bytes cannot be explained, the check is incomplete. `03_commands.md` § `fastgate secrets` says what to do with a finding.

For a separate look through the whole history, the `repo.history` check in `templates/apps-stack/` runs `betterleaks git . --redact --no-banner`. Run it only when asked with `fastgate run repo.history`. It has `reuse: false` because Git history can change while the files stay the same.

## A project's own check

A `custom` is any command that the project already has, run on a rung of the gate (`20_boundaries.md` § Your own commands: `custom`). fastgate judges it by its exit status, so the command must keep these four rules:

1. **Exit 0 only when the rule was proved.** A check that finds nothing to check, such as a census over no app, exits non-zero and names what is missing. Green never means "nothing ran".
2. **Name the file and the line** when it fails, because a finding without a place cannot be fixed.
3. **One implementation.** The gate, CI and any hook run the same command, so a change to the check changes all of them.
4. **A lint rule when it can be.** A rule a linter can express is linter config, not a script and not a test. Write a script only for what no linter can do, such as reading the settings contract or validating Compose files.

A check that reads what Git does not track, such as an ignored `.env`, asks a daemon, or checks that a folder can be written, needs `reuse: false`, because no file in the tree records what it depends on (`04_reuse.md` § What fastgate does not see).

## Linters

| Language | Tools | In fastgate |
|---|---|---|
| Python | Ruff, for lint and format; mypy or ty | lint and types come by themselves. The format is a `custom` (`20_boundaries.md` § Python) |
| Rust | rustfmt, Clippy | they come by themselves |
| TypeScript | Oxlint, oxfmt, tsc | they come by themselves; `bun check` can stand in for tsc |
| Go | gofmt, golangci-lint (with `go vet` and gocyclo) | a `custom` each: `run: [sh, -c, 'test -z "$(gofmt -l .)"']` with `type: format`, because `gofmt -l` exits 0 even when it lists files, and `run: [golangci-lint, run, ./...]` with `type: lint` |

Turn on the rule for errors that nobody hears, because a swallowed error is a common fault in code that agents write: `errcheck` and `nilerr` in golangci-lint, `S110` in Ruff, `clippy::let_underscore_must_use` in Clippy, and `@typescript-eslint/no-floating-promises` in ESLint, which needs type information. They see only the plain form. The change review finds the rest (`16_review.md` § The change review).

Keep each app's lint config in the app, because an app lifted out of the repository must still lint: `[tool.ruff]` in `pyproject.toml`, `.oxlintrc.json` beside `package.json`, `clippy.toml` beside `Cargo.toml`, `.golangci.yml` beside `go.mod`. Keep repository-wide tools, such as `knip.json`, at the root. A linter run without its config reports only its defaults, and Ruff's defaults hold no complexity rule.

Complexity is a lint rule with a threshold. The floor is a cyclomatic complexity of 10 per function and a cognitive complexity of 15 where the tool measures it, because past those numbers a function holds more paths than one test file covers:

| Tool | Setting |
|---|---|
| Ruff | select `C901`, with `max-complexity = 10` under `[tool.ruff.lint.mccabe]` |
| Clippy | `cognitive-complexity-threshold = 15` in `clippy.toml`, with the `cognitive_complexity` lint on |
| golangci-lint | gocyclo with `min-complexity: 10` in `.golangci.yml` |
| Oxlint | no cyclomatic rule, so use its proxies: `max-depth` 4, `max-lines-per-function` 80 and `max-params` 5 |
| ESLint | `complexity` at 10 |

Change a threshold only with the user, and record the number and its reason in the project's `AGENTS.md`, because a threshold raised to pass one function stops guarding every other.

## Layer rules are lint config

A rule about the code's shape that a tool can prove, such as "a service never imports a router" or "only `config.py` reads the environment", is a linter rule. Add it when the second app arrives, or when the rule is broken a second time, because architecture is what drifts across many green gates.

| Language | Tool | Expresses |
|---|---|---|
| Python | import-linter, or Ruff's `TID` banned-import rules | layer direction, banned imports with an allowlist |
| TypeScript | dependency-cruiser, or eslint-plugin-boundaries | feature and layer boundaries, `max-lines` for a file cap |
| Rust | the crate edges in `Cargo.toml`, Clippy, cargo-deny | one crate per layer: the dependency graph is the rule |
| Go | depguard through golangci-lint | banned imports per package |

Write no test harness of your own for these, because a registry of rules with fixtures is a framework the project then maintains. Write a custom check only for a rule no tool expresses, when that case first happens.

## Git hooks

Add hooks on the user's word, usually at the second contributor or with CI. A hook calls fastgate, never a tool directly, so the hook and the gate cannot disagree:

```yaml
# lefthook.yml at the root. Pin lefthook in the project's tool file and install the hooks with the
# project's setup command, or they never fire.
pre-commit:
  commands:
    lint:
      run: fastgate lint      # only while the project has no lint of its own (below)
pre-push:
  commands:
    gate:
      run: fastgate gate --delta origin/main   # the whole gate over the branch; exit 0 when nothing changed
```

- `fastgate lint` exits 3 (FG9014) when a change reaches a `custom` with `type: lint` or `format`, such as golangci-lint. A project with one leaves out the pre-commit hook, because only `fastgate gate` runs it.
- Use `fastgate gate --delta <base>` on pre-push, not `fastgate run --changed <base>`, because `run --changed` exits 3 (FG6026) when the branch has nothing beyond `<base>`, such as on a second push.
- Keep `fastgate merge` out of hooks, because it refuses to run under `GIT_INDEX_FILE`, which git sets for a hook (`03_commands.md` § `fastgate merge`).
