---
name: fastgate
description: Adopt, run and read fastgate, the command-line program that picks a repository's tests, lint, format and typecheck checks from its Git changes, runs them under one queue shared by every run on the machine, judges every test case, and reuses passes across the worktrees of one repository. Use this skill whenever a repository has a fastgate.toml or the user mentions fastgate, and whenever someone asks to add fastgate to a project, write or fix fastgate.toml, pick a starter config for a Rust workspace, a TypeScript, Python or Go project or a monorepo, run `fastgate run`, `gate`, `lint`, `typecheck`, `plan` or `check`, read an FG error code such as FG6021 or FG9014, understand exit 3 ("could not run"), parse fastgate's `--json` output, find out why a run waits in the queue, share or stop sharing results between git worktrees, deal with a flaky or over-budget test, or call fastgate from a project's own gate script or CI. Use it even when the user never says fastgate but asks to "only run the tests my change touches", "stop worktrees rebuilding and retesting the same thing", or "why did the test gate exit 3".
---

# fastgate

fastgate is one program that anyone can run in any Git repository. It reads `fastgate.toml` at the project root, turns the changed paths into the targets they reach, runs each target under a queue that every fastgate run on the machine shares, and judges every test case on its own. It needs no other tool around it. A project's own gate script, such as a `ctl gate` verb, is one possible caller.

The installed program is the authority on every flag, key and code, because it describes its own version. When this skill and the program disagree, follow the program:

- `fastgate --help` and `fastgate <command> --help`: commands, flags, defaults and exit codes.
- `fastgate help <topic>`: `config-files`, `selection`, `exit-codes`, `json`, `home-folder`.
- `fastgate explain <code>`: what an FG code means and its fix.
- `fastgate config explain <key>`: a config key's meaning, default and source, such as `target.<name>.budget`.
- `fastgate --skill`: the edit loop for the installed version.
- `fastgate land <branch>`: queue a checked landing. See [the landing queue](references/06_queue-and-status.md#land-a-branch) for verdicts, postsubmit and the pushable commit.

## Words this skill uses

- A **target** is one named entry in `fastgate.toml`, `[target.<name>]`, that its `runner` executes.
- A **default target** has `selection = "default"`, which a target gets unless it sets another. It is in the full run, and changes select it. An `affected` target is selected only by changes, and an `opt-in` target runs only by name.
- A **unit** is a target whose `runner` is a lint, format or typecheck tool: `ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`, `mypy`, `ty` or `tsc`. fastgate runs the tool and reads its output itself.
- A **rung** is one step of `fastgate gate`. The four rungs run in order: lint, typecheck, test, check.
- A **tier** is `fast`, the default, or `heavy`. A heavy target holds slow cases on purpose, so it sets its own `budget`.
- A **lease** is the share of threads and memory a run holds from the machine's queue while it works.
- A **lane** is the queue's class for a run. Short runs in the edit lane go ahead of whole suites in the suite lane. Optional idle pre-gating uses the speculative lane and yields to foreground work.

## Adopt fastgate in a repository

1. Run `fastgate --version`. If the command is missing, read `references/01_install.md` and ask the user where their fastgate comes from, because installing a program for the account is the user's call.
2. Find the project root: the folder that holds the repository's top manifest. `fastgate.toml` goes there, because fastgate finds it by walking up from the current folder and every path in it is relative to it.
3. Copy the template that matches the project from the table below to `fastgate.toml`. When no template fits, run `fastgate init` in the root to discover the packages, then reshape its output like the nearest template. `init` writes test targets only, with no rules and no units.
4. Adapt the template: target names, `owns` globs, and each tool's exact `version`. A Rust target's `packages` takes the `name` from the crate's `[package]` table, which can differ from its folder name. Read `references/02_config.md` for every key a template uses.
5. Create each lockfile the project lacks: `cargo generate-lockfile` (add `--offline` with no network), `bun install`, `uv lock` or `go mod tidy`. The Rust runner builds with `--locked`, so without `Cargo.lock` every Rust target stops with exit 3, and the messages blame nextest instead of the lockfile.
6. When the config has a format unit, run its tool once over the whole project, such as `node_modules/.bin/oxfmt` for an `oxfmt` unit. A change to `fastgate.toml` makes the format unit check every file in its scope, so the first gate fails on any file that was never formatted.
7. Commit `fastgate.toml`, the lockfiles and the formatted files, or at least `git add` them. `fastgate check` reads only the files Git tracks, and it does not warn about an untracked one.
8. Run `fastgate check` until it prints no error and no warning. A warning such as FG4012 (a tracked file matches no rule) means a change to that file runs every default target.
9. Run `fastgate plan` to see every target and why it was chosen. On a branch, also run `fastgate plan --changed <base>`, with `<base>` the branch the work started from, such as `main`. A rule that selects too much or too little shows here before you spend a run on it.
10. Prove the whole project with the command the next section names, and report its exit code.

## Which command proves a change

`fastgate gate` runs its four rungs: lint and typecheck in the edit lane, then test and check in the suite lane. Its lint rung needs at least one lint or format unit (`ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`), and its typecheck rung needs at least one typecheck unit (`mypy`, `ty`, `tsc`, or `clippy` on the typecheck rung). A config without one of each exits 3 with FG9014, whatever the tests did.

Name the change set every time. With no flag, `fastgate gate` checks only the uncommitted changes. On a clean tree its lint, typecheck and test rungs report `no-work`, only the check rung runs, and the gate exits 0 having checked none of the project's code. `fastgate run --changed <base>` differs: with no change it exits 3 (FG6026). Prove a whole project with `fastgate gate --all`, which checks every default and affected target, or with `fastgate run`, which runs every default target. Prove a branch with `fastgate gate --delta <base>` or `fastgate run --changed <base>`.

| Project | Proof | Why |
|---|---|---|
| TypeScript or JavaScript with oxlint, oxfmt and tsc | `fastgate gate --all` | the lint and typecheck rungs have units |
| Python with ruff and mypy | `fastgate gate --all`; if ruff or mypy stops with FG9004, `fastgate run` plus `fastgate check`, with ruff and mypy in the project's own gate | the units read the tools' own output, and some real projects produce output they reject |
| Rust with Clippy and rustfmt | `fastgate gate --all` | Clippy checks the types for its selected packages, and rustfmt checks their formatting |
| Go | `fastgate run` plus `fastgate check` | the same: no Go lint or typecheck unit |
| Monorepo with at least one unit of each kind | `fastgate gate --all` | a change that reaches no unit shows `no-work` on lint and typecheck, and those rungs pass |

Keep the project's own linters, such as gofmt and go vet, in its own gate when fastgate has no unit for them, so a change is still linted. `references/09_wiring.md` shows how to run them under the same queue.

Green is exit 0 over a named change set, and nothing else. Exit 3 means a check could not run or could not be judged, so nothing is known about it.

## Templates

Each template is a complete `fastgate.toml`. Its header says what to change, and every key carries a comment. Each one passes `fastgate check` with no warning on a tree of the shape it describes.

| Template | For |
|---|---|
| `templates/rust-workspace/fastgate.toml` | a Cargo workspace with crates under `crates/` |
| `templates/typescript-bun/fastgate.toml` | a TypeScript project tested with `bun test`, with oxlint, oxfmt and tsc |
| `templates/python-pytest/fastgate.toml` | a Python project managed with uv, tested with pytest, with ruff and mypy |
| `templates/go-module/fastgate.toml` | one Go module at the repository root |
| `templates/monorepo/fastgate.toml` | a TypeScript app, a Python service, a Rust package and a shared folder in one repository |

## The edit loop

Run `fastgate --skill` once per session, because it prints the loop for the installed version. Its core:

```sh
fastgate plan --changed main               # what a run would check, and why
fastgate run TARGET --filter CASE --agent  # one case while you edit
fastgate last --failed                     # the last failure, its rerun command and its log
fastgate run --changed main --agent        # everything the branch reaches, before you hand over
fastgate explain FG6010                    # an error code: meaning and next command
```

`--agent` prints a short summary: the verdict, each failure in a few lines, the next command and the log path. `--json` prints one document an agent can parse (`references/08_json-and-exit-codes.md`).

## Exit codes

| Exit | Meaning |
|---|---|
| 0 | everything asked for ran and passed |
| 1 | a check ran and failed |
| 2 | bad usage or config: fix the command line or a config file |
| 3 | a check could not run or could not be judged, so nothing is known about it |
| 70 | fastgate itself crashed; a bug, never a check result |
| 130 | the run was interrupted |

## When you run this skill

Decide these yourself and keep going:

- which template to start from;
- target and group names, rule order and `owns` globs;
- an `ignore` rule for files no check reads;
- which command proves the change.

Decide these yourself, then name each one in your reply to the user:

- a budget above the default, or a target in the heavy tier, because a slow case fails on purpose;
- `cache-inputs = "declared"` on a target, because it promises that the rules name every input;
- `path-independent = true` on a target, because it promises that moving the checkout or scratch path cannot affect the verdict when the recorded inputs match;
- an explicit `[project] id`, because it decides which checkouts share passes;
- `selection = "opt-in"` on a target, because the target then never runs on a change.

Stop and ask the user before:

- installing or upgrading fastgate;
- setting `FASTGATE_GUARD=off` on a machine that has user systemd, because it removes the memory guard;
- `fastgate cache enable` after a sample disagreed, because the disagreement may be a real flaky test;
- `fastgate queue hold` or `cancel` on a run you did not start, because the queue holds every project's runs on the machine.

## Hard limits

- Never report exit 3, `could-not-run`, `not-run` or `unknown` as a pass, because fastgate uses them exactly when nothing is known.
- Never delete or move anything under the fastgate home (`~/.fastgate`, or `$FASTGATE_HOME`), and never edit its state by hand, because it holds every project's passes, timings and queue records. `fastgate cache prune` and `fastgate builds` clean it through the program. The exceptions are these repairs, which `fastgate help home-folder` names, each only on the user's word:
    - restore a lost or broken `VERSION` to the two numbers the home was written in;
    - move aside an entry of the wrong kind, or a link below the home;
    - close a home other users can reach with `chmod -R go-rwx <home>`;
    - edit the global `fastgate.toml`, which changes every project on the machine.

  To keep working while the user decides, point `FASTGATE_HOME` at a fresh folder.

## References

| Question | Page |
|---|---|
| How do I install fastgate and pin its version? | `references/01_install.md` |
| How do I write and adapt `fastgate.toml`, and what does `fastgate check` verify? | `references/02_config.md` |
| What do `run`, `gate`, `lint`, `typecheck` and `plan` do, and which changes do they see? | `references/03_commands.md` |
| When is a pass reused, and what invalidates it? | `references/04_cache.md` |
| What do the worktrees of one repository share, and what do they not? | `references/05_worktrees.md` |
| Why does my run wait, and what does `fastgate status` show? | `references/06_queue-and-status.md` |
| How do I enable and inspect idle pre-gating? | `references/06_queue-and-status.md` |
| How do I read performance insights or fix a flaky or slow test? | `references/07_flaky-and-slow.md` |
| How do I read `--json` output, the event stream and the exit codes? | `references/08_json-and-exit-codes.md` |
| How do I call fastgate from a project's own gate script or CI? | `references/09_wiring.md` |
| How do I fix a run from the FG code it printed? | `references/10_fg-codes.md` |
