# Static checks: the checks that read code and never run it

This page owns which static checks a project runs, the rules a project's own check must keep, the linters and their thresholds, layer rules, and git hooks. `03_commands.md` § `fastgate gate` owns the rungs and their verdicts. `02_config.md` § Lint, format and typecheck units owns the keys of a unit.

## The floor and the rest

Every project runs the gate's four rungs from its first commit: lint, typecheck, test and check. Each costs seconds and catches the cheapest kind of bug when it is typed. Every other check joins when its trigger below fires, on the user's word, because a young project pays for each one on every change. Recommend one with its reason. Do not add it unasked. A check leaves the same way, on the user's word, when it costs more than it catches. A check, hook or suite the project never added is no finding in a review, because its absence is the user's choice.

| Check | Industry name | Where it runs | When it joins |
|---|---|---|---|
| Formatting | Code formatting | a format unit, shown in the lint row | the first commit |
| Style and correctness | Linting, static analysis | a lint unit | the first commit |
| Complexity threshold | Cyclomatic and cognitive complexity | a rule in the linter's config (§ Linters) | the first commit |
| Layer and import boundaries | Architecture tests, fitness functions | a rule in a linter's config (§ Layer rules are lint config) | the second app |
| Type checking | Static typing | a typecheck unit | the first commit |
| The repository's own contract: layout, settings, the brief | Repo lint, policy as code | a command unit on the check rung that runs the repository's own check script | the first commit |
| Dead code, unused exports and dependencies | Dead-code detection | an opt-in command unit on the check rung | the first dead-code cleanup |
| Security patterns in source | SAST | an opt-in command unit on the check rung | the first external user or deploy |
| Known-vulnerable dependencies | SCA, vulnerability scanning | `fastgate vulnerabilities`, which every project has without a unit (§ Known vulnerabilities) | the first commit |
| Committed secrets | Secret scanning | an opt-in command unit on the check rung, with `cache-inputs = "never"` | the first external user or deploy |
| Copy-pasted code | Clone detection | an opt-in command unit on the check rung | a refactor round |
| Images and bundles build | Build verification | a command unit on the check rung | the first image or bundle |

Filled units to copy: `templates/apps-stack/` holds the dead-code, security, secret and copy-paste checks as opt-in units (knip, deptry with `ruff check --select F401,F841`, bandit, gitleaks and jscpd), and `templates/bun-web/` holds a build check (`app-build`). Copy the ones the project needs, and pin each one's tool in the project's tool file when its check joins, not before, because an unused pin is one more version to keep current. More fit the same shape: `govulncheck ./...` for Go, `staticcheck` for unused Go code (U1000), and `cargo udeps --workspace --all-targets` for Rust when the project pins a nightly toolchain for it. Clippy's `dead_code` already runs on the lint rung.

An opt-in unit runs only when named, as `fastgate run knip gitleaks`, so the gate stays fast on every change. Run the opt-in checks by name when a stage closes, or when a change touched their subject, such as a new dependency. A check that reports zero on every run is one people stop reading, so keep the slow and rarely useful ones out of the default gate.

Give a scanner of your own whose answer depends on a database outside the repository, such as `govulncheck`, `cache-inputs = "never"`: an advisory database changes without a commit, so a stored pass could hide a new advisory. From 0.6.0 a gate with nothing else to run still answers from the scanner's green run in a gate of the last 24 hours, so run the scanner by name before a release (`04_reuse.md` § A gate with nothing else to run). A dead-code census and a clone count depend only on the files, so they keep their pass.

## Known vulnerabilities

`fastgate vulnerabilities` needs no unit and no tool: it reads the lockfiles itself (`03_commands.md` § `fastgate vulnerabilities`). Its lists are OSV's, the same records `cargo audit`, `npm audit` and `pip-audit` show, so add none of those beside it. Keep a project's own scanner unit only for what fastgate does not look at:

- Go's standard library, because `go.mod` does not name the Go that builds. `govulncheck` sees it, and also says whether the code calls the function.
- Packages from Git, a folder or a private registry, because no public list names them.
- npm's history of malicious packages, which is off by default.
- A manifest without a lockfile, and a lockfile fastgate cannot read, such as `bun.lockb` or `Pipfile.lock`. It calls these unknown, so the user can commit or convert the lockfile.

It says that a version is affected, never that the project calls the vulnerable code. Read the advisory before you call a finding urgent.

## A project's own check

A command unit is any command the project already has, run on a rung (`02_config.md` § Lint, format and typecheck units). fastgate judges it by its exit status alone, so the command must keep these four rules:

1. **Exit 0 only when the rule was proved.** A check that finds nothing to check, such as a census over no app, exits non-zero and names what is missing. Green never means "nothing ran".
2. **Name the file and the line** when it fails, because a finding without a place cannot be fixed.
3. **One implementation.** The gate, CI and any hook run the same command, so a change to the check changes all of them.
4. **A lint rule when it can be.** A rule a linter can express is linter config, not a script and not a test. Write a script only for what no linter can do, such as reading the settings contract or validating Compose files.

A check that reads what Git does not track, such as an ignored `.env`, asks a daemon, or checks that a folder can be written, needs `cache-inputs = "never"`, because no file in the tree records what it depends on (`04_reuse.md` § What fastgate does not see).

## Linters

| Language | Tools | Units |
|---|---|---|
| Python | Ruff, for lint and format; mypy or ty | `ruff`, a `ruff format --check` command unit, `mypy` or `ty` |
| Rust | rustfmt, Clippy | `rustfmt`, `clippy` |
| TypeScript | Oxlint, oxfmt, tsc | `oxlint`, `oxfmt`, `tsc` or `bun-check` |
| Go | gofmt, golangci-lint (with `go vet` and gocyclo) | command units: `sh -c 'test -z "$(gofmt -l .)"'`, because `gofmt -l` exits 0 even when it lists files, and `golangci-lint run ./...` |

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
      run: fastgate lint      # only while the lint and format rungs hold native units alone (below)
pre-push:
  commands:
    gate:
      run: fastgate gate --delta origin/main   # the whole gate over the branch; exit 0 when nothing changed
```

- `fastgate lint` exits 3 (FG9014) when a change selects a command unit on the lint or format rung, such as `ruff format --check` or golangci-lint. A project with such a unit leaves out the pre-commit hook, because only `fastgate gate` runs command units.
- Use `fastgate gate --delta <base>` on pre-push, not `fastgate run --changed <base>`, because `run --changed` exits 3 (FG6026) when the branch has nothing beyond `<base>`, such as on a second push.
- Keep `fastgate merge` out of hooks, because it refuses to run under `GIT_INDEX_FILE`, which git sets for a hook (`03_commands.md` § `fastgate merge`).
