# Flaky and slow tests

## Read performance insights

After work runs, `fastgate run --json` and `fastgate gate --json` may include an `insights` array. Each suggestion has a code, unit kind, target, optional subject, evidence with units in the key names, and a `next` argument vector. Use the Analytics page of `fastgate tui` or `fastgate status --machine --json` to read the project's saved suggestions, including after a cache hit. Insights are advisory and leave the selection and verdict alone.

The terminal reports up to three new or worsening suggestions. Set `show-insights = false` under `[project]` in `fastgate.toml` to silence those lines. Structured suggestions remain available.

| Code | Evidence and action |
|---|---|
| FG6910 | One case bounds its target or executable lane at the observed width. Inspect the case and split independent work or replace real-time waits. |
| FG6911 | A small share of cases accounts for a large share of case time. Inspect the slowest cases and split the work that can run independently. |
| FG6912 | One module or executable accounts for a large share of a target's case time. Plan a sub-target with its own lane. |
| FG6913 | One target bounds the measured gate. Review its target plan and split independent work. |
| FG6914 | A recent case or unit median rose relative to older comparable samples. Examine which inputs or work changed. |
| FG6915 | Comparable samples vary substantially. Check for real-time waiting, shared resources, and load-sensitive assertions. |
| FG6916 | Recorded output is large or growing. Open the target log and quiet routine output. |
| FG6917 | The measured peak approaches the verified memory grant. Review the grant and tmpfs evidence before raising the memory share. |

Use the evidence scope when acting. An executable-lane estimate and a full target wall time describe different measurements. Memory and tmpfs numbers come from the same verified grant.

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
