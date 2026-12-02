# Call fastgate from a project's own gate script or CI

fastgate needs no wrapper. A project that already has a gate command, such as `make check`, a `scripts/gate.sh`, or a `ctl gate` verb, calls fastgate from it and keeps three rules:

1. Run `fastgate check` first, because a config error makes every later answer wrong.
2. Keep exit 3 apart from 0 and 1 all the way out, because 3 means a check did not run.
3. Run the project's other heavy steps under the same queue with `fastgate queue exec`, so they wait their turn with every other fastgate run on the machine.

## An example gate script

This script proves the changes since a base branch. It uses `fastgate gate` where the config has native lint and typecheck units, and `fastgate run` plus the project's own linters where it has none, as for Rust. It exits with the worst result: 1 when anything failed, else 3 when anything could not run, else 0.

```sh
#!/usr/bin/env bash
# The project's gate: the changes since the base branch, proved by fastgate.
set -uo pipefail
base=${1:-main}
worst=0

# Record one step's exit. A failure (1) outranks could-not-run (3), which
# outranks a pass. Usage errors, crashes and interrupts stop the gate at once.
step() {
  "$@"
  local rc=$?
  case $rc in
    0) ;;
    1) worst=1 ;;
    3) [ "$worst" -eq 1 ] || worst=3 ;;
    *) echo "gate: '$*' exited $rc" >&2; exit "$rc" ;;
  esac
}

step fastgate check

# With native lint and typecheck units (TypeScript, Python):
#   step fastgate gate --delta "$base"
# Without them (Rust, Go): the tests through fastgate, the linters under its queue.
step fastgate run --changed "$base" --agent
step fastgate queue exec --threads 1-4 -- cargo clippy --workspace --all-targets --locked -- -D warnings
step fastgate queue exec --edit -- cargo fmt --all --check

exit "$worst"
```

`fastgate run --changed` exits 3 with FG6026 when nothing changed since the base, because a run that checked nothing cannot pass. A gate script that must pass on an unchanged branch runs `fastgate run` with no `--changed` there, which checks every default target.

## Reading the result in a script

Use the exit code for the verdict. Use `--json` when the script must say more, and read `ok`, `exit_code` and `diagnostics[].code`, `cause` and `next` (`08_json-and-exit-codes.md`). Keep the run's log: `--agent` and `--json` both name it, and `fastgate last` finds it later.

## In CI

- A CI container usually has no user systemd manager, so the memory guard cannot start and every run exits 3 with FG6031. Set `FASTGATE_GUARD=off` there; fastgate then runs children with no guard and says so. Results are not reused with the guard off.
- `FASTGATE_HOME` must be an absolute path when you set it.
- A fresh CI machine has an empty home, so nothing is reused and every selected target runs.
- `--headless` prints nothing and leaves the verdict to the exit code; the log is still written.

## `ctl` as one caller

A repository with a `ctl` command can run fastgate from its gate verb like any other script. This repository's own `ctl gate-queue run -- <command>` is one such caller: it runs each heavy command through a pinned fastgate binary's `queue exec`, and it refuses a binary whose `--version` differs from its pin. Nothing in fastgate needs `ctl`.
