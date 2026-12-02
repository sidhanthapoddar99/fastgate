# Flaky and slow tests

fastgate treats a test that needs a retry, or that grows slow, as a failure, because a check that passes only sometimes, or only on an idle machine, proves nothing.

## A case that passed only after a retry

A case that failed once and then passed fails the run with FG6016 (exit 1), and its pass is never stored for reuse. Do not hide the retry: find out why the first attempt failed.

- fastgate's two nextest engines run Rust tests with retries off, so a Rust test gets one attempt.
- For a command target with `junit = true`, fastgate reads retries from the JUnit report. A case counts as retried when it carries a `fastgate.retries` property above zero, or a `flakyFailure`, `flakyError`, `rerunFailure` or `rerunError` element.
- fastgate stores a JUnit target's pass only when the report proves zero retries for every case (`04_cache.md` § What stops a pass from being reused).

fastgate's source ships two reporters that write `fastgate.retries` on every case, under `apps/fastgate/reporters/`. Ask the user for a fastgate checkout to copy them from:

| Reporter | Use |
|---|---|
| `fastgate_pytest_retries.py` | put it where Python can import it, then add `-p fastgate_pytest_retries --junitxml={junit}` to `python -m pytest` in the target's command |
| `vitest-retries.mjs` | copy it into the project, then pass `--reporter=./vitest-retries.mjs` to `vitest run`. It writes only when fastgate supplies `FASTGATE_JUNIT` |

## A case that ran over its budget

Each case's own time is judged against its target's `budget`. `02_config.md` § Budgets and tiers says which targets get the `30s` default.

| Code | Exit | Meaning | Fix |
|---|---|---|---|
| FG6011 | 1 | the case passed, but over its budget, on a machine that was not over-full | make the case faster or split it; or move the target to the `heavy` tier with its own `budget`. Raising a budget is a decision to tell the user about |
| FG6023 | 3 | the case ran over its budget while the machine was over-full, so the load may be the cause | run it again when the machine is quieter; it is neither a pass nor a failure |

The runner stops a case at three times its budget. `fastgate times` lists the slowest cases with their newest time, the one before it, the median and the 95th percentile; `fastgate times <target> --slowest 5` narrows it.

## Finding the causes before they flake

`fastgate lint-tests` reads the test code, without running it, and warns about what makes tests slow or flaky:

| Rule | Finds |
|---|---|
| `test-length`, `test-file-length`, `test-logic` | a test or test file that is too long, or holds too much logic |
| `test-sleep`, `test-real-clock` | a fixed sleep, or an assertion that real time passed; each finding names the fake clock or wait to use instead |
| `test-fixed-port`, `test-shared-path`, `test-global-env`, `test-shared-database` | state that breaks parallel runs and many worktrees: a literal port, a file at a fixed path outside a temporary folder, an environment change nothing restores, a fixed database name |

It reads Rust, Python, TypeScript and JavaScript tests. Every rule warns at most. `--changed <ref>` checks only the test files changed since the merge base. A comment `fastgate: allow <rule> -- <reason>` on a test, or on the line above a finding, allows it.
