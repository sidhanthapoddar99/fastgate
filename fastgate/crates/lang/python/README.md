# fastgate-lang-python

Holds everything fastgate knows about pytest, behind the run crate's `Language` hook, so the run crate never names it.

## Public API

| Item | What it gives |
|---|---|
| `Python` | the run's `Language` for the tests of a Python project. `Python::new` takes the project's folder in fastgate's home for what past runs taught. The CLI registers it |
| `Folder` | the type of that folder's maker |

## How a target runs

| Module | Its job |
|---|---|
| `env` | finds the Python from the variables the tests get, the same for the run and its pass: `executable`, `UV_PROJECT_ENVIRONMENT`, the project's `.venv` or `venv`, Poetry's environment, an active one, then the system's when no lock file is there. It never installs, and names the command that does |
| `runner/plan`, `groups` | one process, or groups of files over the run's cores: the fewest that end within 5% of the best split. The first group takes every file that no other lists, so a new file still runs |
| `runner/over` | in a run without times: when a process has ended, a new one in its place takes the last files that wait in another. Each process claims a file before it starts it, and so does fastgate before it gives one away, so every file has one process |
| `process` | starts `reporters/pytest/run.py` and reads its private event stream. A process proves something only when its end line, its exit and its cases agree |
| `runner/stop` | tells a failure the moment it is certain, and ends the run after it unless every case is asked for. In groups a failure is certain when the files that ran before its file in the last pass did so again. So each group keeps the project's own order, also in a run over a change: a file moved to the front would fail sooner, and its red would come later, after a second look |
| `runner/order` | looks once more, in the project's own order, at a file that failed in its group, and keeps what that shows |
| `runner/early` | starts that check in the place of the first group that ends with a file in doubt, while other groups still run. A failure in it counts only in a file that began after the last group had ended. After any other failure the check ends at once, and one that runs alone takes its place |
| `runner/search` | finds the one earlier file that another needs: the last one, then those in its folder, then the rest. The first part that cures the file ends the others |
| `records` | the times and the order of the last run. It places files and spares a second look. It never answers for a test |
| `facts` | the interpreter, the installed packages and the plugins, for the key of a stored pass |

pytest itself says when a project needs one process: its own xdist, a conftest with the hooks of an xdist controller, coverage, or a report in one file. The runner then starts one pytest with the project's own arguments. A run of some cases is always one process, and it teaches the record nothing.

A check or a part of a search that is of no more use ends after its present case and runs its teardowns, so it leaves nothing behind that the next process would meet.

A file that passes only on its second look is green with a warning, and no pass of that run is stored. With the file before it alone it passes too, or the whole target runs in one process from then on. A file that failed only because the early check ran it at the same time gets a warning of its own, and nothing is kept.

## Depends on

- `fastgate-run`, for the `Language` trait this crate fills, the runner contract, the event stream and the process launcher.
- `fastgate-workspace`, for the typed run config, the files Git lists and which files are tests.
- `fastgate-exec`, for how a group of processes ended.
- `fastgate-base`, for atomic file writes.
- `fastgate-diag`, for the diagnostics a run reports.
- serde and serde_json write a process's job and the record.
- sha2 names the content of the installed packages.
- tempfile makes the tests' short temporary folder.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-lang-python`). The end-to-end tests are the CLI's, in `crates/interface/cli/tests/runners/pytest.rs`. They drive a real pytest and need `FG_PYTEST_PYTHON`, a Python with pytest and pytest-xdist, so plain runs skip them. `scripts/release/live-tests.sh runners::pytest` installs the pinned one and runs them.

## PostgreSQL for xdist

For a full xdist suite, set `database` to a database with one shared shard and no copy hooks. Set `worker-urls-env` to a free project variable and `split = false`. Each run starts its own worker servers and removes them after it, and the pass key holds the state of the database: its image, server settings, inputs, build commands and hooks. So an unchanged suite reuses its pass, and a change to a migration runs it again. Fastgate supplies the controller's `DATABASE_URL` and a space-separated URL per worker in index order. The worker processes inherit no controller libpq defaults. The grant determines `--numprocesses`. Do not pass a second worker count. The project must close any databases it creates before the controller exits.
