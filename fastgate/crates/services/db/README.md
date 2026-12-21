# fastgate-db

Brokers test PostgreSQL: one shared server per identity, a migrated template per migration set, and a fresh copy of the template for each test case, dropped when the case ends.

The broker runs on Linux only. On other systems the crate holds just `unavailable`, which returns the `FG7021` diagnostic: the broker could not run on this system.

## Public API

| Module | What it gives |
|---|---|
| crate root | `Session`, `SessionOptions`, `Opened`, `Closed` and `finish_run`: a database run that starts or finds the server, builds the template, records the run and writes the run file. `Database` and `Hook` (from `spec`), `RunFile`, `Capacity`, and `Borrowers`, `BorrowerAction` and `BorrowerMaintenance`, through which the broker asks the queue whether a run's process tree has retired |
| `spec` | `Database`, `Hook`, `Urls`: one database as a run uses it, resolved from config by the caller, so the broker reads no TOML |
| `server` | `Server`, `Spec`, `Shard`, `Record`, `ensure`, `management`, `target`, `home_tag`: one shared server per identity, started under an exclusive lock and used under a shared one |
| `template` | `ensure`, `Ready`, `key`, `retire`, `drop_database`, `wait_build_lock`, `scan_sql`, `server_url`: a template built once per migration set, scanned and sealed before it is published |
| `copy` | `Copy`, `Created`, `plan`, `drop_copy`, `rename_sql`, `all_taken`, `DRAWS`: one copy per case, with its schemas renamed |
| `lease` | `Lease`, `By`, `list`, `SUFFIX`: the file that says a copy is a run's and holds what its cleanup needs |
| `lifecycle` | `open`, `cleanup`, `Opened`, `Cleaned`, `leased`, `urls`, `admissions`, `cases_dir_of`: a copy from its lease to its drop, shared by `wrap-db`, `db copy`, `db drop`, a session's end and `db gc` |
| `wrap` | `wrap_scoped`, `Ended`, `case_name`: one case on its own copy, with the wrapper staying the test's parent and passing its output on with the copy's password masked |
| `handout` | `copy`, `drop`, `Handed`: `db copy` and `db drop` for a caller inside a run, such as a pytest fixture |
| `bind` | `bind`, `Bound`, `clear_inherited`: the variables a case and its hooks run with, all naming their own copy |
| `child` | `Guard`, `PassOn`, `pass_on`, `die_by`, `shell_code`: run a test as a child and stay its parent, pass termination signals on, and end by the child's signal or its shell exit code |
| `control` | `Control`: the session's private copy and drop socket for a test worker |
| `target` | `Target`: a session that a run's worker opens inside the run's own share, with a copy made and dropped in that process for each case. Each case reserves its connections while it has its copy |
| `state` | `state`: one digest of what a database gives a case, told without a server, for a pass that rests on it |
| `gc` | `collect`, `Report`, `Stop`, `KEEP`: drop the copies of ended runs, forget those runs and stop idle servers; anything uncertain is kept and reported |
| `status` | `report`, `Report` and its server, shard, database and run parts, `server_folders`, `idle_seconds`: what the broker holds, read only |
| `records` | `RunRow`, `DbRow`, `reserve_run`, `forget_run`, `runs`, `databases`, `check_format`: the run rows in each server's management database |
| `roles` | `OWNER`, `server_setup_sql`, `build_sql`, `lost`: who signs in where; each copy has a login role of its own, and `lost` finds roles whose copy is gone |
| `ident` | `Identity` and the name rules: the `fg` prefixes, `copy_name`, `run_of_copy`, `template_name` |
| `runfile` | `RunFile` and `FORMAT`: everything a case needs for one run, in one JSON file of format 3; a reader refuses any other format by its number |
| `wire` | `Conn`, `Target`, `Row`, `PgError`, `scram`, `base64`: a small PostgreSQL client with SCRAM-SHA-256 sign-in and simple queries |
| `procs`, `timing` | the start time that authenticates a socket peer, and `CopyTimings` and `DropTimings` |

The `test-fixtures` feature adds the hidden `test_fixture` module: disposable Docker servers for the live tests.

## Copy hook ownership

The `before-rename`, `after-copy` and `before-drop` hooks receive `FASTGATE_DB_WRAPPER_PID` and `FASTGATE_DB_WRAPPER_BIRTH`. The second value is the Linux start time in clock ticks from field 22 of the owner's `/proc/<pid>/stat`. The owner is the target worker, the wrapper or the process requesting a handout. A hook worker receives both variables in its request's `environment` map. The schema names in `FASTGATE_DB_SCHEMAS` match `FASTGATE_DB_URLS` in order. On a socket these lists are `schemas` and `urls`.

Fastgate verifies the owner before invoking either setup hook. A hook that records ownership should check that same pair again when it publishes the record. Cleanup can run after the owner exits. It receives the original identity, with an empty birth if an older lease lacks that evidence. Make cleanup safe to retry even if setup did not finish.

Use `before-rename` to reserve names while the template schemas still have their old names. The base URL connects to the new copy as its ordinary borrower. The broker then renames the schemas with that login. Prebuilt pools and database-creating roles cannot use this stage. A failed command prevents handout.

By default each hook runs once with literal arguments. Set `expand = "copy"` to expand `{database}`, `{schema}`, `{owner-pid}` and `{owner-birth}` in arguments. Use `{{` and `}}` for literal braces. The program name is fixed. Use `expand = "schema"` to run once per schema, bringing that schema and its URL to the front for the invocation. Keep credentials in the environment.

## Controller databases

`Target::open_workers` supplies a controller login without database creation rights. Each worker receives a login with creation rights on its own PostgreSQL server. The queue takes the Docker caps out of the runner's memory limit before launch. When the workers finish, they must have dropped the databases they created. The last session stops its isolated servers after checking ownership and borrowers. Ambiguous ownership or failed cleanup prevents a pass.

Before starting a container, the broker records the Docker engine, home, server and container ID against the queue grant. After a worker dies the starter checks that its process tree has ended and retires the private servers. If the starter dies too, run `fastgate db gc --stop` from the same home with the same Docker engine. The queue keeps charging the grant until the recorded containers are gone. A database whose ownership cannot be verified needs investigation.

## Depends on

- `fastgate-diag`, because every failure is a `Diagnostic` with a `db` code.
- `fastgate-base`, for the run ID, atomic writes, file locks, child launch, hex, the clock, the boot ID, the run-file variable name and the path glob dialect of template inputs.
- `fastgate-queue`, for the queue `Store` and `TreeState`: a copy is dropped only once the queue proves its run's tree has exited, and a session reserves through the `Queue`.
- `fastgate-schedule`, for the `Request`, `Wait`, `Ask` and connection pool a session's reservation and its capacity use.
- `fastgate-exec` for cancellation and child retirement on Linux. Tests take scratch from the fixture runtime.

## Tests

Unit tests sit beside the code, such as `src/server/start/tests.rs` and `src/test_fixture/tests.rs`. The integration tests are one harness, `tests/main.rs`; the `tests/live*.rs` suites start real PostgreSQL servers in Docker through the fixture, each in a private home and queue.

Run them with `fastgate run services` from the repo root, or `fastgate run services --filter <part of a name>` for some, or by hand from `fastgate` with `cargo test -p fastgate-db` under the repository's memory guard, which `AGENTS.md` names. The live tests need Docker.
