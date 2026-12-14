---
name: fastgate
description: Adopt, run and read fastgate, the command-line program that picks a repository's tests, lint, format and typecheck checks from its Git changes, runs them under one queue shared by every run on the machine and judges each test case. Use this skill whenever a repository has a fastgate.toml or the user mentions fastgate, and whenever someone asks to add fastgate to a project, write or fix fastgate.toml, write a first config with `fastgate init`, run `fastgate run`, `gate`, `lint`, `typecheck`, `plan` or `check`, read an FG error code such as FG6021 or FG9014, understand exit 3 ("could not run"), parse fastgate's `--json` output, find out why a run waits in the queue, deal with a flaky or over-budget test, or call fastgate from a project's own gate script or CI. Use it even when the user never says fastgate but asks to "only run the tests my change touches", "stop worktrees rebuilding and retesting the same thing", or "why did the test gate exit 3".
---

# fastgate

fastgate is one program that anyone can run in any Git repository. It reads `fastgate.toml` at the project root, turns the changed paths into the targets they reach, runs each target under a queue that every fastgate run on the machine shares, and judges every test case on its own. It needs no other tool around it. A project's own gate script, such as a `ctl gate` verb, is one possible caller.

The installed program is the authority on every flag, key and code, because it describes its own version. When this skill and the program disagree, follow the program:

- `fastgate --help` and `fastgate <command> --help`: commands, flags, defaults and exit codes.
- `fastgate help <topic>`: `config-files`, `selection`, `exit-codes`, `json`, `home-folder`.
- `fastgate explain <code>`: what an FG code means and its fix.
- `fastgate config explain <key>`: a config key's meaning, default and source, such as `target.<name>.budget`.
- `fastgate --skill`: the edit loop for the installed version.

## Words this skill uses

- A **target** is one named entry in `fastgate.toml`, `[target.<name>]`, that its `runner` executes.
- A **default target** has `selection = "default"`, which a target gets unless it sets another. It is in the full run, and changes select it. An `affected` target is selected only by changes, and an `opt-in` target runs only by name.
- A **unit** is a target whose `runner` is a lint, format or typecheck tool: `ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`, `mypy`, `ty` or `tsc`. fastgate runs the tool and reads its output itself.
- A **rung** is one step of `fastgate gate`. The four rungs run in order: lint, typecheck, test, check.
- A **tier** is `fast`, the default, or `heavy`. A heavy target holds slow cases on purpose, so it sets its own `budget`.
- A **lease** is the share of threads and memory a run holds from the machine's queue while it works.

## Adopt fastgate in a repository

1. Run `fastgate --version`. If the command is missing, read `references/01_install.md` and ask the user where their fastgate comes from, because installing a program for the account is the user's call.
2. Run `fastgate init` in the folder that holds the repository's top manifest. It writes a test target for each project that its manifests prove, checks the file, and starts none of the project's tools. `fastgate init --print` shows the text and writes nothing.
3. Read what it left out. Each entry says why. Add the missing targets, an `ignore` rule for files no test reads, and lint, format and typecheck units if the project wants them, from `references/02_config.md` and `templates/monorepo/fastgate.toml`. After an edit, run `fastgate check` until it prints no error and no warning.
4. Commit `fastgate.toml` and the project's lockfiles, or at least `git add` them. The Rust runner builds with `--locked`, so without `Cargo.lock` every Rust target stops with exit 3.
5. Run `fastgate run` and report its exit code.

## Which command proves a change

`fastgate gate` runs lint, typecheck, test and check in order under one machine grant. When the config has no unit for the lint or the typecheck rung, that rung shows `no-work` with an FG9014 warning, and the verdict line names it, so a green gate without units is proof for the tests alone.

Name the change set every time. With no flag, `fastgate gate` checks only the uncommitted changes. On a clean tree its lint, typecheck and test rungs report `no-work`, only the check rung runs, and the gate exits 0 having checked none of the project's code. Its last lines then say that no test ran. `fastgate run --changed <base>` differs: with no change it exits 3 (FG6026).

| What to prove | Proof |
|---|---|
| A whole project | `fastgate gate --all` |
| A branch | `fastgate gate --delta <base>` |

Keep the project's own linters, such as gofmt and go vet, in its own gate when fastgate has no unit for them, so a change is still linted. When a unit stops with FG9004, because it cannot read its tool's output, keep that tool there too. `references/09_wiring.md` shows how to run them under the same queue.

Green is exit 0 over a named change set, and nothing else. Exit 3 means a check could not run or could not be judged, so nothing is known about it.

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

- which of the projects that `init` left out to add;
- target and group names, rule order and `owns` globs;
- an `ignore` rule for files no check reads;
- which command proves the change.

Decide these yourself, then name each one in your reply to the user:

- a budget above the default, or a target in the heavy tier, because a slow case fails on purpose;
- `cache-inputs = "declared"` on a target, because it promises that the rules name every input;
- an explicit `[general] id`, because it names the project's share of the home;
- `selection = "opt-in"` on a target, because the target then never runs on a change.

Stop and ask the user before:

- installing or upgrading fastgate;
- setting `FASTGATE_GUARD=off` on a machine that has user systemd, because it removes the memory guard;
- `fastgate queue cancel` on a run you did not start, because the queue holds every project's runs on the machine.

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
| How do I inspect retained artifacts and run logs? | `references/04_cache.md` |
| What do the worktrees of one repository share, and what do they not? | `references/05_worktrees.md` |
| Why does my run wait, and what does `fastgate status` show? | `references/06_queue-and-status.md` |
| How do I read performance insights or fix a flaky or slow test? | `references/07_flaky-and-slow.md` |
| How do I read `--json` output, the event stream and the exit codes? | `references/08_json-and-exit-codes.md` |
| How do I call fastgate from a project's own gate script or CI? | `references/09_wiring.md` |
| How do I fix a run from the FG code it printed? | `references/10_fg-codes.md` |
