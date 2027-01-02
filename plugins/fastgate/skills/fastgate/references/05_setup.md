# Set fastgate up in a real project

`fastgate init` writes the smallest config that runs the tests it finds. A real project needs more: several languages, a database, shared files, generated code, slow suites and a CI to match. Follow these steps in order, because each one feeds the next. The facts about each key stand in `02_config.md`, `20_boundaries.md`, `21_recipes.md` and `18_resources.md`.

For a new project, keep the default test group. For example, after `cargo new app`, run `fastgate init` in the crate, commit the config and run `fastgate run`. A successful empty inventory says `no test here yet`. Add a test and run it again. Setting `test: false` disables the first test too.

For example, with `"scripts": {"test": "vitest run"}` in `package.json`, run `fastgate init` before adding your first test file. Plain `vitest`, `vitest run`, `jest` and `bun test` can use the native group when the boundary covers the whole folder. A missed filter or a path that matches nothing still fails. Keep the project’s own command for steps that prepare the tests.

For an unrestricted Jest, Vitest or Bun group, fastgate asks the tool to accept an empty suite only when the folder has no file with a conventional test name. If discovery fails and the report names `src/a.test.ts`, check the tool’s include and exclude patterns, workspace projects and test roots. A project can still set its own empty-suite policy.

## Contents

- 1. Survey the project
- 2. Run `fastgate init`
- 3. Complete the config
- 4. Verify
- 5. Decide, record and ask

## 1. Survey the project

Read the project before you write any config, because a boundary that misses what a test reads gives a green that proves nothing. Work from the files Git tracks, because `fastgate check` reads only those.

```sh
git ls-files | grep -E '(^|/)(Cargo\.toml|package\.json|pnpm-workspace\.yaml|pyproject\.toml|go\.(mod|work)|CMakeLists\.txt|CMakePresets\.json)$|\.(sln|slnx|csproj|fsproj)$'
git ls-files '.github/workflows/*' .gitlab-ci.yml .circleci Jenkinsfile Makefile justfile Taskfile.yml 'scripts/*'
git ls-files '*compose*.y*ml' '*Dockerfile*' '.devcontainer/*'
```

| Look at | What to find | What it decides |
|---|---|---|
| Manifests and workspaces | Cargo's `[workspace]` with `members` and `exclude`, and one below the top; `workspaces` in `package.json`; `[tool.uv.workspace]`; the `use` lines of `go.work`; the solutions of .NET | the boundaries and their `uses` |
| Lockfiles | `Cargo.lock`, `bun.lock`, `package-lock.json`, `uv.lock`, `go.sum`, `packages.lock.json` and the like | each must be in Git |
| Pins | `rust-toolchain.toml`, `.mise.toml`, `.tool-versions`, `.python-version`, `global.json` | a tool without a pin, also Rust without an exact release, can find other things on another computer |
| CI | every step that tests, lints or checks types: its command, flags, features, variables and `services:` | the groups of tests, with `features`, `flags`, `env`, `ignored` |
| Task runners | `Makefile`, `justfile`, the `scripts` of `package.json`, `scripts/` | the variables it sets, what it builds first, the services it starts |
| Services | Compose files, Dockerfiles, `services:` in CI, Testcontainers in the packages | a file in `resources/`, or `container-images` |
| Databases | `migrations/`, `alembic/`, `prisma/`, `.sqlx/`, `DATABASE_URL` in test code, tests with `#[ignore]` | `resources/database.yaml` with `scripts/pg.sh` |
| Data | `fixtures/`, `testdata/`, snapshots; in tests, paths that leave their own folder: `../`, `CARGO_MANIFEST_DIR`, `include_str!`, `__file__`, `__dirname` | `paths`, `uses`, `reads` |
| Generated files | `build.rs`, generators for `.proto` or OpenAPI, `generated/`: in Git, or written before the tests | a recipe, or a line in `.fastignore` |
| What tests read while they run | variables, the network, the clock, the home folder | `env`, `checks.variables`, `reuse: false` |
| Slow or special tests | `#[ignore]`, pytest markers, Go build tags, CTest labels, browser tests | a group with `when: asked`, `limit`, `case-limit` |

Write down every test, lint and type check that CI runs. Step 4 compares the config with that list.

## 2. Run `fastgate init`

1. `fastgate --version`. When it is missing, read `01_install.md` and ask the user before you install it.
2. `fastgate init` in the repository's top folder. When the project has `.fastgate/fastgate.yaml` already, run `fastgate init --print` and compare.
3. Read what it left out and why. Each one is a decision: add it, or say in your reply why not.
4. Look at a `test` script in `package.json` that builds or generates before it tests. Make a recipe of the first part, and let the group run the tool itself.

The generated YAML uses one space before a comment and quotes globs such as `paths: ["**"]`. If the project sets a different quote style, format `.fastgate/` with its own formatter before committing.

With Jest's `testRegex`, `init` writes the folders in `roots` under `test.unit.files`. For example, `roots: ['./tests']` at the top gives `files: [tests]`. If the folders are unclear, `files: ["**"]` lets Jest discover the whole suite. Replace it only when you can name every test folder from the repository root. The commented line is an example.

When a TypeScript tool is present but no `tsconfig.json` is at the boundary root or above it, `init` writes `typecheck: false`. It cannot tell which nested projects must build first. Add the project's own command, for example `custom: { types: { type: typecheck, run: [npm, run, typecheck], reads: [] } }` when that script checks the whole boundary and reads nothing outside it. Remove `typecheck` from `gate.without` if listed.

## 3. Complete the config

Compare the nearest template in `SKILL.md` with the survey. The comment at the top of its `fastgate.yaml` names the tree that it fits. Then go through this table. Write only what differs from the normal value.

| The project has | Write |
|---|---|
| **several parts or languages** | one boundary for each, one language in each, and `uses` for what it imports |
| a file that all parts read, such as a lockfile, `.mise.toml` or a schema | a boundary with only `paths`, named in `uses` |
| a Cargo workspace of many crates | one boundary for all of it. A change then runs only the crates that it reaches |
| a second Cargo workspace inside | a boundary of its own |
| tests that need other features, variables, a server or `#[ignore]` | a group for them under `test`, beside `unit` |
| a test that opens files outside its own package, or a doc anywhere | `reads` in the group, or `reads` at the top |
| pytest, Vitest, Jest or Bun | nothing more. Install the packages first, because fastgate installs nothing. With a choice, `tools: { test: bun }` in the language's file |
| Go with build tags or `-race` | `env: { GOFLAGS: "-race" }` |
| CMake whose tests need an option | `configure: { flags: [-DBUILD_TESTING=ON] }` in `languages/c.yaml` |
| **files that a tool makes before the tests** | a recipe, `21_recipes.md` |
| files that a build or a test writes into the project | write them outside, or name them in `.fastignore` when no test reads them |
| **a database, a container, a server** | a service from a template, `18_resources.md`, and `refresh` where tests write |
| tests that start their own containers, as with Testcontainers | `container-images` in the group |
| a variable that a test needs and fastgate takes away, such as `SSH_AUTH_SOCK` | `checks.variables.keep` |
| **slow tests, a browser suite, a real service** | a group with `when: asked` and its own `limit` and `case-limit` |
| groups that must run in an order | `after` |
| a result that no file shows, such as the network or the clock | `reuse: false` |
| **a linter or a check that fastgate does not know**: ESLint, `go vet`, golangci-lint, clang-tidy, a licence check, the project's own check script | a `custom` with its `type`, and `reads` |
| code that no linter should see, such as generated files | `except` under `lint` and `typecheck` |
| no lint or no type check at all, on purpose | `gate: { without: [typecheck] }` |
| tools from a version manager | `checks: { wrap: [mise, exec, --] }`, when they are not on `PATH` |

A test that fails for now goes in `.fastgate/skip.yaml`, with the user's yes. Unity projects are not supported; leave one out and say so.

## 4. Verify

1. `git add` the new files. `fastgate check`, and read each warning. A file in FG2049 is mostly fine, a code file outside every boundary is not.
2. `fastgate plan` lists the checks. `fastgate plan --explain <path>` for one source file of each part, a shared file and a doc. Compare with the survey.
3. Compare each CI command with the check that runs it: features, flags, variables. Name every command that stays in CI.
4. `fastgate run`. When a test also fails under the project's own command, report it as a fault of the project. Look at what `when: asked` groups do before you start one, because they can reach real services.
5. `fastgate check --reads <group>` for a group that opens files at run time, on Linux.
6. Commit, and run the same again: everything answers from its pass. For a check that runs again, `fastgate why <check>` says why (`04_reuse.md`).
7. Change one file, and `fastgate run --delta HEAD` runs what you expect.
8. `fastgate run`, which checks everything.
9. Go through the check in `optimizations/00_index.md`: a config that runs too much is green too.

Report the setup as working only when a bare `fastgate run` exits 0, and name the command.

10. Put the daily rules into the project's `AGENTS.md`, with its own check names, because an agent reads that file in every session and this skill only sometimes. Look for older lines there that say something else, such as "run one check at a time", and take them out:

```markdown
## Tests

- Run all checks that you work on in one command: `fastgate run api.unit web.unit --agent`. Add `--filter <text>` for some tests, and repeat it for more texts. Every text holds for all named checks.
- You are not the scheduler. Don't run checks one after another and don't split them, because fastgate knows the free cores and memory and decides what runs when. It starts nothing new after the first red test: add `--no-fail-fast` to see every result.
- Before you hand over: `fastgate run --delta main`. Exit 3 is no pass.
```

## 5. Decide, record and ask

`SKILL.md` § What you decide says what to decide alone, what to name and what to ask. A setup adds these.

Name in your reply:

- every suite that CI runs on each change and that you gave `when: asked` or `change`, because no run takes one with `asked` by itself;
- every CI command that no check runs.

Ask the user before you:

- change the project's own code, tests, CI or pins, such as marking tests `#[ignore]` or pinning a Rust release;
- add an entry to `.fastgate/skip.yaml`.

End the reply with the boundaries and their checks, every choice that you named, every warning that stays with its reason, and the verify commands with their results.
