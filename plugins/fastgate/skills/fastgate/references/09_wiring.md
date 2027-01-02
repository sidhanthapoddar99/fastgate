# Call fastgate from a project's own check script or CI

Start the script inside the project, below the folder that holds `.fastgate/`, because queue and reporting commands also need a project. A project that already has a check command, such as `make check` or `scripts/check.sh`, calls fastgate from it and keeps three rules:

1. Run `fastgate check` first, because a config error makes every later answer wrong.
2. Keep exit 3 apart from 0 and 1 all the way out, because 3 means a check did not run.
3. Run the project's other heavy steps under the same queue with `fastgate queue exec`, so they wait their turn with every other fastgate run on the machine.

## An example check script

This script proves the changes since a base branch with `fastgate run`. Give the project's own linters and checks to fastgate as `custom` commands (`20_boundaries.md` § Your own commands: `custom`), so it runs and reuses them, instead of calling them here. The script exits with the worst result: 1 when anything failed, else 3 when anything could not run, else 0.

```sh
#!/usr/bin/env bash
# The project's checks: the changes since the base branch, proved by fastgate.
set -uo pipefail
base=${1:-main}
worst=0

# Record one step's exit. A failure (1) outranks could-not-run (3), which
# outranks a pass. Usage errors, crashes and interrupts stop the script at once.
step() {
  "$@"
  local rc=$?
  case $rc in
    0) ;;
    1) worst=1 ;;
    3) [ "$worst" -eq 1 ] || worst=3 ;;
    *) echo "check: '$*' exited $rc" >&2; exit "$rc" ;;
  esac
}

step fastgate check

# Lint, format, type checks, the tests and the project's own commands. What the
# project has none of on purpose stands in `gate.without`.
step fastgate run --delta "$base"

# A heavy step that is no check, such as a release build, still waits its turn:
# step fastgate queue exec -- make dist

exit "$worst"
```

`fastgate run --delta` exits 0 when nothing changed since the base, and when a change lies outside every boundary and no `reads` names it. `verdict.state` is `no_work` then, so report it as no work and not as a pass. A script that must check the whole project runs a bare `fastgate run`, which leaves out only the checks with `when: asked`. A script that still calls `fastgate gate`, `lint` or `typecheck` gets exit 2 (FG1039): `03_commands.md` § Old commands.

## Reading the result in a script

Use the exit code for the verdict. Use `--json` when the script must say more, and read it as `08_json-and-exit-codes.md` says. Keep the run's log: `--agent` and `--json` both name it, and `fastgate last` finds it later.

## Old commands

Check what the script does with the result after upgrading to 0.12.0 or later. `fastgate run api` includes lint, type checks and the project's own checks for `api`. Use `fastgate run api --only tests` to run just its tests. If a script treats each reader in `fastgate plan --json` as a test, switch it to `fastgate plan --only tests --json`. The full plan includes lint and type checks as readers too.

## In CI

- Run `fastgate run --delta <base>`, where `<base>` is the target branch as CI fetched it on a pull request, such as `origin/main`, and the commit the branch held before the push on a push. A CI checkout has no uncommitted changes, so `--delta HEAD` there checks nothing.
- Fetch the history back to `<base>`, because `--delta` needs the merge base of `<base>` and `HEAD`, and a default shallow clone, such as `actions/checkout` with its depth of 1, does not hold it. Set `fetch-depth: 0`, or fetch the base branch.
- Expect no secrets in a pull request's build from a fork, because the host withholds them. A test that needs one fails there, so put it in a group with `when: asked` and run that where the secret exists.
- Update fastgate on every runner before you merge a config of a newer form, because an older one cannot read it.
- For TypeScript, pin the same Bun version locally and in CI, or write `typecheck: tsc` under `tools` in `languages/typescript.yaml`. `fastgate why web.typecheck` says which one ran.
- A CI container usually has no user systemd manager, so the memory guard cannot start and every run exits 3 with FG6031. With `FASTGATE_GUARD=off` there, fastgate checks that the children cannot swap. If it can verify that, it runs them without the guard and warns with FG6031. Otherwise it stops before running a check.
- In a container, the home folder of the account lies on the image's `overlay` file system, and every run exits 3 with FG8022 ("filesystem type overlay is not proven local"), because the queue's locks need a disk they are proven on. Mount a volume or a memory disk there: `docker run --tmpfs /root ...` for root. A container has no runtime folder, so the private files of a run lie on its memory disk, `/dev/shm`, beside its temporary files. Docker makes that 64 MB large; give a suite that needs more `--shm-size=1g`. Before 0.7.2 such a run exits 3 with "private scratch could not be prepared", and `--tmpfs /run/user/0:mode=700` avoids it. `HOME` and `FASTGATE_HOME` do not move the queue.
- A fresh CI machine has an empty home, so nothing is reused and every check runs.
- When `secrets.level` is set, install Betterleaks 2 in a step before the run, and set `merge.into`, because a CI checkout often has no `origin/HEAD`. With `level: fail`, a full run without the tool or without a known landing branch exits 3.
- On fresh CI machines, `fastgate run` omits the line about unread lists if the project has no `vulnerabilities` section. The JSON verdict still says `unknown`. An explicit section such as `vulnerabilities: {}` or a stale list keeps the line visible.
- When `vulnerabilities.fail-on` is set, run `fastgate vulnerabilities refresh` in a step before the run, because fastgate never reads a list by itself in CI, and a full run without one exits 3. The step downloads the whole list for each language of the project, 3 to 39 MB, and the small one of CI steps, so keep `vulnerabilities/` in fastgate's home in the CI's cache between jobs: the step then fetches only what changed. On GitHub Actions, after fastgate is installed (`path` is the folder in fastgate's home, `~/.fastgate` unless `FASTGATE_HOME` names another):

```yaml
- uses: actions/cache@v6
  with:
    path: ~/.fastgate/vulnerabilities
    key: fastgate-lists-${{ github.run_id }}   # a new key each time, so the newer lists are saved
    restore-keys: fastgate-lists-
- run: fastgate vulnerabilities refresh
- run: fastgate run --delta origin/main
```

- `fastgate run --headless` keeps the CI log short: the exit code carries the verdict, and fastgate still writes its own log.
