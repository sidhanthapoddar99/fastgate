---
name: fastgate
description: Set up, run and read fastgate, the command-line program that runs a project's tests, lint and type checks, reuses every pass a change cannot affect, and shares one machine between many runs. Use it whenever a repository has a fastgate.toml or the user mentions fastgate; to add fastgate to a project or set it up properly, as in "set up fastgate in this project" or "configure fastgate properly", also beyond what `fastgate init` writes: a monorepo, a Rust workspace of many crates, several languages, a backend with a database or Docker services, a frontend, shared data, slow suites, or a CI to match; to write or fix fastgate.toml; to run or read `fastgate run`, `gate`, `plan`, `why` or `last`; for an FG error code such as FG6021 or exit 3 ("could not run"); to parse its `--json`; to find out why a target reruns, waits or is slow; or to call it from a script or CI. Use it too when the user never says fastgate but asks to run only the tests a change touches, to stop worktrees rebuilding and retesting the same thing, or to keep several agents' test runs from overloading one machine.
---

# fastgate

fastgate runs a project's tests, linters and type checks with the project's own tools. It stores each pass with everything the tests read, so an unchanged target answers in about a tenth of a second, also in another worktree. Every run on the machine goes through one queue.

The installed program is the authority, because it describes its own version. When this skill and the program disagree, follow the program:

- `fastgate <command> --help`: flags, defaults and exit codes.
- `fastgate explain <code>`: what an FG code means and its fix.
- `fastgate config explain <key>`: a setting's meaning, default and source, such as `target.<name>.timeout`.
- `fastgate why <target>`: why a target ran or was reused.

## Name the checkout

fastgate checks the project your shell stands in. When the code you edit is in another folder or worktree, name that checkout instead of trusting the current folder, because a green for another checkout proves nothing about your change:

```sh
fastgate run --dir <folder>          # as if started in <folder>; short form -C
fastgate run --worktree <name>       # this repository's worktree with that branch or folder name
```

Both work on every command. The verdict line of `run` and `gate` ends with the checkout it tested, such as `in slot-3 (my-branch)`: read it before you report green. Every command that fastgate prints then carries `--dir`, so paste it as it is.

## Find your task

| You want to | Do this |
|---|---|
| Set up fastgate | § Set it up |
| Prove a change | § Prove a change |
| Read a failure | `fastgate last --failed`, then its `next:` line |
| Know why a target runs again | § A target runs every time |
| Know why a run waits | `fastgate queue`, then `references/06_queue-and-status.md` |
| Use the result in a script or CI | § Exit codes, then `references/08_json-and-exit-codes.md` and `references/09_wiring.md` |
| Report a crash, a wrong pass or an unclear error in fastgate itself | `references/11_report.md` |

## Set it up

These steps fit a small project. For a real one, with many crates or packages, several languages, services, shared data or a CI to match, follow `references/05_setup.md` instead, because it surveys the project first and verifies the result against CI.

1. Run `fastgate --version`. If the command is missing, read `references/01_install.md` and ask the user before you install it.
2. Run `fastgate init` in the repository's top folder. It writes `fastgate.toml` with a test target for each project it finds, and a `.fastgate/` folder for suites that run only by name. It starts none of the project's tools. Read what it left out, because each entry says why.
3. `git add` the new `fastgate.toml`, `.fastgate` and every lockfile. `fastgate check` reads only tracked files, and Rust targets build with `--locked`.
4. Run `fastgate check`, and fix each warning. The usual ones are files that no rule matches: give a file an `owner`, or `ignore = true` when no test reads it, such as a README. Without a rule, a change to that file runs every default target. That is right for `fastgate.toml` itself, so leave its warning, or give it to a group with `reaches = ["@default"]`.
5. Run `fastgate run` twice. The second run must say `reused from the last pass, nothing ran`. If a target ran again, see § A target runs every time.
6. Add lint, format and type checks if the project uses them, and run `fastgate gate --all`. `references/02_config.md` § Lint, format and typecheck units lists them.

This is a filled example:

```toml
[cache]
exclude = ["target"]          # Cargo's build folder, which no test here reads

[target.core]                 # cargo test for one crate
runner = "rust"
packages = ["core"]

[target.api]                  # pytest, in its own folder
runner = "pytest"
cwd = "api"
owns = ["api/**"]             # a change below api/ selects this target

[target.docs]                 # any other command: exit 0 is a pass
runner = "command"
command = ["sh", "scripts/check-docs.sh"]
owns = ["docs/**", "scripts/check-docs.sh"]

[target.core-clippy]          # a lint unit, for `fastgate gate`
runner = "clippy"
rung = "lint"
version = "0.1.100"           # as `cargo clippy --version` prints it
follows = ["core"]            # needs an exact release in rust-toolchain.toml

[[rule]]
paths = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "crates/core/**"]
owner = "core"

[[rule]]
paths = ["*.md", ".gitignore"]
ignore = true
```

Pin each tool in the project, such as Go in `.mise.toml` or Rust in `rust-toolchain.toml`. A tool that does not start gives exit 3, and a different version is a different pass. fastgate never installs a Rust toolchain: a pinned release this machine lacks gives exit 3 with rustup's cause, so install it with `rustup toolchain install`. A lint or typecheck tool that mise pins is never installed either: fastgate starts it with mise's own installs turned off.

## Prove a change

```sh
fastgate run TARGET --filter CASE --agent  # one case, while you edit
fastgate run --changed main --agent        # everything the branch reaches, before you hand over
fastgate gate --delta main                 # the same with lint and type checks
fastgate run                               # every target; unchanged ones are reused
fastgate gate --all                        # the whole project with lint and type checks
```

- Put your own base branch in place of `main`. `--changed HEAD` means your uncommitted work. Before a repository's first commit there is no base, so use `fastgate run`.
- Name the change set. A bare `fastgate gate` checks only uncommitted changes, so on a clean tree it passes and has tested nothing.
- With nothing changed, `fastgate run --changed <base>` exits 3, because it has proved nothing.
- `--agent` prints a short summary: the verdict, each failure, the next command and the log path.
- Do not add `--no-cache` to be safe. A reused pass counts, and in about one run in a hundred, fastgate runs one reused target again to check itself.

Report green only for exit 0 over a named change set, and say which command proved it.

## A target runs every time

Run `fastgate why <target>`. Its `cache:` line names the cause, most often a file that the run itself writes:

| It says | Do this |
|---|---|
| `x` appeared, or changed, during the command | If no test reads `x`, git-ignore it and add it to `[cache] exclude`. Better still, write it to a temporary folder |
| the ignored `x` changed during the command | Add `x` to `[cache] exclude`, if no test reads it. A common `x` is the build folder that another target fills at the same time, such as Cargo's `target` |
| `x` was written and holds what it held before | Run once more, and the pass is kept |
| the target's command starts Docker or Podman | Name its images in `container-images`, if its containers start fresh or their data changes no result (`references/04_reuse.md` § Containers) |
| the target's command uses SSH or `kubectl` | Nothing: fastgate cannot see that input, so it runs the target each time |
| a Rust target's files changed, after an edit outside its packages that no test reads, such as `docs/` | Give such files a rule with `ignore = true`. For a target that runs no doctests, a reads table can list what its tests do read instead (`references/04_reuse.md` § The reads table). Then run `fastgate check` |

Then run twice to confirm. One target that writes a file into a shared folder can make other targets run again too, so fix the writer. Never exclude a file that a test reads, because a change to it would then be reused as a pass.

## Time and memory limits

- A single test case that takes longer than 30 s fails. Raise it with `budget` on the target.
- A plain `command` target has no such limit. Every target stops after 60 minutes, or after its own `timeout`.
- fastgate sizes memory by itself and learns from earlier runs. Set `[share] memory` only when the program tells you to.

## Exit codes

| Exit | Meaning |
|---|---|
| 0 | everything asked for passed |
| 1 | a check ran and failed |
| 2 | bad usage or config: fix the command line or `fastgate.toml` |
| 3 | a check could not run or could not be judged, so nothing is known about it |
| 70 | fastgate itself crashed |
| 130 | the run was interrupted |

A script branches on the exit code, or on `exit_code` in the `--json` document. `verdict.state` is `could_not_run` for exit 2 as well as for exit 3. A build that failed has an empty `failures` list, and its cause is in `verdict.reason`.

## When you run this skill

Decide these yourself and keep going: which projects that `init` left out to add, names, rule order, `owns` globs, an `ignore` rule for files no check reads, and which command proves the change.

Decide these yourself, then name each one in your reply:

- a larger `budget` or a target in the heavy tier, because a slow case fails on purpose;
- a file in `[cache] exclude`, because fastgate then never looks at it;
- `cache-inputs = "declared"`, because it promises that the rules name every input;
- each `data-readers` entry, each entry of the reads table and each `container-images` list, because each one promises what the tests read;
- `selection = "opt-in"`, because the target then never runs on a change.

Stop and ask the user before:

- installing or upgrading fastgate;
- `FASTGATE_GUARD=off` on Linux, because it removes the memory guard;
- `fastgate queue cancel` on a run you did not start, because the queue holds every project's runs on the machine;
- `fastgate report send --yes`, because it posts a public issue that cannot be taken back. Show the user the drafted file first.

## Hard limits

- Never report exit 3, `could-not-run`, `not-run` or `unknown` as a pass, because fastgate uses them exactly when nothing is known.
- Never delete, move or edit anything in fastgate's home (`~/.fastgate`, or `$FASTGATE_HOME`) by hand, because it holds every project's passes and timings. `fastgate cache prune` cleans it. `fastgate help home-folder` names the few repairs, and each needs the user's word. To keep working meanwhile, set `FASTGATE_HOME` to a new folder.

## Words

- A **target** is one `[target.<name>]` entry, and its `runner` runs it. A **default target** is in the full run and is selected by changes. An `affected` target is selected only by changes, and an `opt-in` target runs only by name.
- A **unit** is a target whose runner is a linter, formatter or type checker.
- A **rung** is one step of `fastgate gate`: lint, typecheck, test, check.
- A **lease** is the share of cores and memory that a run holds from the queue.

## References

| Question | Page |
|---|---|
| How do I install fastgate or pin its version? | `references/01_install.md` |
| What can `fastgate.toml` hold, and what does `fastgate check` verify? | `references/02_config.md` |
| What exactly do `run`, `gate`, `lint`, `typecheck` and `plan` do? | `references/03_commands.md` |
| When is a pass reused, what does fastgate not see, and what do worktrees share? | `references/04_reuse.md` |
| How do I set fastgate up in a real project: many crates, several languages, services, CI? | `references/05_setup.md` |
| Why does a run wait, and what does `fastgate status` show? | `references/06_queue-and-status.md` |
| How do I fix a flaky or a slow test? | `references/07_flaky-and-slow.md` |
| How do I read `--json` and the event stream? | `references/08_json-and-exit-codes.md` |
| How do I call fastgate from a gate script or CI? | `references/09_wiring.md` |
| What do the most common FG codes mean? | `references/10_fg-codes.md` |
| How do I report a problem with fastgate itself to its maintainers? | `references/11_report.md` |
| What does a config for a common shape of project look like? Each template's top comment names the tree it fits | `templates/rust-workspace/`, `templates/python/`, `templates/js-workspaces/`, `templates/go/`, `templates/cmake/`, `templates/dotnet/`, `templates/fullstack/` (Rust, PostgreSQL, Redis and a frontend), `templates/monorepo/` (several languages) |
