# Tests and suites: the kinds, where they live, and the rules every suite keeps

This page owns the kinds of test, where their files go, the rules a suite keeps so its result can be trusted, database suites and the browser suite. `13_static-checks.md` owns the checks that do not run code. `02_config.md` owns the keys that make fastgate run a suite.

## The kinds

A unit test beside non-trivial logic is ordinary work at any stage and needs no decision. Every other kind joins on the user's word when its trigger fires, because each one costs time on every run that selects it. Recommend it with its trigger. Do not add it unasked.

| Test | Industry name | In fastgate | When it joins |
|---|---|---|---|
| One function, class or module; edges; error paths; regressions | Unit testing | a group of the app's boundary | the first logic worth keeping |
| A real database, HTTP API, queue or third-party client | Integration testing | a group that names a service in `resources` | the first database-backed feature you would be sorry to break |
| Data races | Race detection | `env: { GOFLAGS: -race }` in every Go boundary | the first Go code: races are cheapest to find here |
| One full user flow in a browser | Smoke test | the first spec of the browser suite | a flow worth protecting (§ The browser suite) |
| Every critical flow, failure and recovery | End-to-end testing | the browser suite, `when: asked` | a flow someone would be paged for |
| Random and malformed input, invariants | Property-based testing, fuzzing | a group with `when: asked` | a parser or a codec exists |
| Load, stress, leaks, benchmarks | Performance testing | a `custom` with `when: asked` and `reuse: false` | a latency or throughput target exists |

Runners: pytest, Vitest, Jest, `bun test`, `cargo test`, `go test`, CTest and `dotnet test` come with the boundary's language. An integration test uses the same runner against real engines, calling the app through a client such as httpx or supertest. Playwright runs as a `custom`. Hypothesis and fast-check run inside pytest and Vitest. cargo-fuzz, pytest-benchmark, criterion and k6 run as a `custom`. `templates/apps-stack/` has groups for property tests (Hypothesis, fast-check, cargo-fuzz) and benchmarks (pytest-benchmark, criterion), and `templates/fullstack/` has the browser suite.

A Go fuzz target is a test function, so every Go test run already judges it with its seed corpus. Run it with `-fuzz` only by name, because fuzzing has no natural end.

## Where tests live

| Kind | Where | Why |
|---|---|---|
| Unit and component | next to the file: `thing.py` and `test_thing.py`, `Thing.tsx` and `Thing.test.tsx`, a `#[cfg(test)]` module in Rust, `thing_test.go` in Go | the test moves and is deleted with its code |
| Integration | `<app>/tests/`, or Rust's `<crate>/tests/` | they read the app from outside, through its public face |
| End-to-end | `<frontend>/e2e/`, one spec file per user flow | one failing flow names one file |
| Property and fuzz | `<app>/tests/fuzz/`, or Rust's `<crate>/fuzz/` for cargo-fuzz | a group with `when: asked` names one folder in `files` |
| Benchmarks | `<app>/tests/perf/`, or Rust's `<crate>/benches/` | the same |
| Fixtures | `<app>/tests/fixtures/` or `testdata/` | the app's boundary owns them, so a fixture edit selects its tests |

Keep no root `tests/` folder for several apps. Each app owns its suite, so its boundary selects exactly its own tests.

## Rules every suite keeps

A test that follows them can also answer from its last pass. `../optimizations/12_tests-that-keep-their-pass.md` shows how to write tests so that an edit reruns, rebuilds and writes as little as possible.

- Run a backend suite against real engines, not mocks of them, because a mock agrees with the code that wrote it. Use SQLite in tests only when the app ships on SQLite.
- A test that cannot reach its engine fails and names the engine. It never skips itself green, because a skipped suite in a green run reads as a tested one.
- A test sets the settings its path needs, such as sign-in turned on, through the app's settings object. It never inherits them from a checkout's `.env`, because each worktree holds its own values and the same test then passes in one and fails in another.
- A run owns every disposable thing it makes: a schema, a container, a port, a folder. Give each a unique name, because two runs that share mutable data fail each other at random. Remove each one when the run ends, pass or fail, because leftovers pile up until a disk or an engine fills.
- Pay a setup once per run or once per suite, not once per test, such as one migration per run and one database copy per suite, because a setup per test multiplies by the size of the suite.
- Keep a test that needs something live, such as Docker or a remote, in a group of its own, because one such test makes every test beside it run each time.
- Wait for the exact state a test needs, such as a health check or a row, never for a fixed time, because a sleep that passes on an idle machine fails on a shared one.
- Give each wait one deadline, a constant the whole suite shares, of about a minute. The deadline only turns a hang into a failure, so a passing test never waits for it. A 15 s deadline fails tests that pass alone once the suite runs beside builds on a busy machine.
- Put a heavy test behind a switch that is off by default, because every default run would otherwise pay for it. In Cargo the switch is a feature with `required-features`, so the default build skips its compile too (`15_test-speed.md` § Rust builds that write less shows the `Cargo.toml` form). In pytest it is a marker, such as `heavy`, that `addopts = "-m 'not heavy'"` leaves out. Then give the heavy test a group with `when: asked` that turns the switch on, such as `features: [heavy-tests]` for Rust or `flags: [-m, heavy]` for pytest, because a test behind a switch that nothing turns on never runs.
- Test the contract, not old bytes. Assert what the code promises: an output's shape, a round trip, a refusal by name. A test that compares output byte for byte with an old release fails on every intended change.
- A state machine's tests cover every allowed move, at least one refused move, and a way out of every state that is not final (`17_state-machines.md` § Converting one machine), because a machine tested one call at a time misses the order of events that breaks it.

## Database suites

`18_resources.md` § PostgreSQL says how to set one up, and `12_worked-examples.md` § Databases shows a whole project. These rules decide how to use it:

- Run a database suite on a server that its run starts, never on a development database or any database a person uses. A development database can be stopped, half-migrated or holding someone's work, and a test that writes there fails on it or destroys it.
- Give the server the PostgreSQL version that production runs. Where production runs an `-alpine` image, take the Debian image of the same version, which needs less processor time, with `POSTGRES_INITDB_ARGS: --locale=C.UTF-8`, which keeps Alpine's order of sorted text.
- Build the schema with the migration tool and the migration files of production, because a schema copied any other way can differ in roles, grants and settings.
- Give each test, or each program that runs tests, its own copy of the migrated data. A copy takes milliseconds where a migration takes seconds.
- Wrapping each test in a transaction that it rolls back is faster than a copy, but only for code that opens no transaction of its own.
- pytest, Vitest and Jest run many tests in one program, so a fixture makes the databases: one for each test, or one for each worker. Read the address in the fixture and never at import, and take a worker's number from its name, so that no two workers share one.
- Drop only a database this run created, after a crash or a SIGTERM too: check its name against a fixed pattern and a marker the run set at creation, such as a comment, and never adopt one that already has the name, because a cleanup that drops by name alone can drop someone else's database.
- A failed connect fails with a message alone. A traceback can print the arguments of a driver's frames, and those can hold the password.
- `15_test-speed.md` § Database suites holds the numbers for sizing pools and workers.

## Docker services

Give a service that a suite needs, such as Redis or a queue, a file in `.fastgate/resources/` (`18_resources.md` § Docker and Compose). fastgate then starts it before the suite, waits until it answers and ends it. A suite that starts its own service in the middle fails after its build and names no cause. Take the name of the stack from `request`, because under the project's own Compose name it would recreate the development containers on the test's data, and its teardown would remove them.

## The browser suite

Add it on the user's word, when a user flow is worth protecting. It is Playwright specs, one file per user flow, in `e2e/` inside the frontend that owns `/`:

1. Add `@playwright/test` to that frontend's devDependencies and `"test:e2e": "playwright test"` to its scripts.
2. Make it test a built stack on throwaway data: the services in `resources`, the app started by the script. Never the development servers, because their state differs from run to run.
3. Give it a `custom` with `when: asked` and a `limit` for the whole suite, in a boundary whose `uses` names both halves, as `templates/fullstack/.fastgate/boundaries/browser.yaml` does. Run it by name: `fastgate run browser.e2e`.

Keep the browser suite out of the default run with `when: asked`, because a browser on every change makes agents stop running the checks. Once added, it stays.
