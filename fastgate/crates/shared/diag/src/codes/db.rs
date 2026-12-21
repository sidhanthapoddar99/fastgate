//! Codes for the test database broker: `FG7000` to `FG7999`. Add each new code to `ALL`.
//!
//! Every broker failure means a test could not run on a database of its own, so nothing is known
//! about the test: each code is "could not run", exit 3, unless the user wrote something wrong.

use crate::{Code, ExitClass};

pub const NO_DOCKER: Code = Code {
    id: "FG7001",
    exit: ExitClass::CouldNotRun,
    title: "Docker is not available",
    explain: "The broker runs its test server as a Docker container of the image the project pins. \
`docker` was not found on `PATH`, or its daemon did not answer, so no server could be started or \
reached. Start Docker (on Docker Desktop, open the app), then run the command again.",
    next: Some("docker info"),
};

pub const DOCKER_FAILED: Code = Code {
    id: "FG7002",
    exit: ExitClass::CouldNotRun,
    title: "a Docker command failed",
    explain: "The broker shells out to `docker` to inspect the image and to start, find or remove its \
own containers. One of those commands exited non-zero; its output is in the notes. The broker \
removes a container only by the ID it got when it created it, after checking that its labels name \
this home and its server, never anyone else's.",
    next: Some("fastgate db status"),
};

pub const SERVER_NOT_READY: Code = Code {
    id: "FG7003",
    exit: ExitClass::CouldNotRun,
    title: "the test server did not accept connections in time",
    explain: "The broker started, or found, its test server, but it did not answer a query over \
loopback TCP within the wait. The container may have crashed (it is removed when it stops, so its \
log is gone), or the machine is too loaded to start it. `fastgate db status` shows what the \
broker knows; `fastgate db gc --stop` removes the server so the next run starts a fresh one.",
    next: Some("fastgate db status"),
};

pub const SQL_FAILED: Code = Code {
    id: "FG7004",
    exit: ExitClass::CouldNotRun,
    title: "the test server refused a broker statement",
    explain: "The broker creates, records and drops databases with plain SQL on its own server. The \
server refused one of those statements, or the connection broke; the cause names the statement's \
job and the server's own message and SQLSTATE. Nothing was judged about any test.",
    next: Some("fastgate db status"),
};

pub const NO_RUN_FILE: Code = Code {
    id: "FG7005",
    exit: ExitClass::Usage,
    title: "no database run is active here",
    explain: "`fastgate wrap-db`, `db copy` and `db drop` work inside one database run, which \
`fastgate db session` starts: it starts the server, builds the template and sets \
`FASTGATE_DB_RUN_FILE` for every process under it. That variable is unset, so there is no run to \
make a copy in. Run the test command under `fastgate db session <database> -- <command>`.",
    next: Some("fastgate db session --help"),
};

pub const BAD_RUN_FILE: Code = Code {
    id: "FG7006",
    exit: ExitClass::CouldNotRun,
    title: "the database run file cannot be read",
    explain: "`FASTGATE_DB_RUN_FILE` names the file `fastgate db session` wrote for its run. It is \
missing, unreadable, written by another fastgate version, or not in the shape this one reads, so \
the broker does not guess which server or template to use. Start the run again under \
`fastgate db session`.",
    next: Some("fastgate db session --help"),
};

pub const TEMPLATE_FAILED: Code = Code {
    id: "FG7007",
    exit: ExitClass::CouldNotRun,
    title: "the template could not be built",
    explain: "A template is a database the project's `build-template` command migrates once, which \
every copy then starts from. The command exited non-zero, or the broker could not seal the result \
as a template; its output is in the notes. No partly migrated database is ever used: the next run \
builds the template again from the start.",
    next: Some("fastgate db status"),
};

pub const COPY_FAILED: Code = Code {
    id: "FG7008",
    exit: ExitClass::CouldNotRun,
    title: "a database copy could not be made",
    explain: "Each test case gets its own database, copied from the run's template with \
`CREATE DATABASE … TEMPLATE`. The copy failed, so the case did not run. The cause holds the \
server's message; a template in use by a connection, or a server out of connections or memory, \
are the usual reasons.",
    next: Some("fastgate db status"),
};

pub const HOOK_FAILED: Code = Code {
    id: "FG7009",
    exit: ExitClass::CouldNotRun,
    title: "a database hook failed",
    explain: "The project's `after-copy` hook prepares a copy for a case, and its `before-drop` hook \
cleans what `after-copy` made outside the database. One of them exited non-zero, so the case \
did not run on a copy prepared as the project asks, or what it made outside the database may remain. \
Its output is in the notes.",
    next: Some("fastgate db status"),
};

pub const UNKNOWN_DATABASE: Code = Code {
    id: "FG7010",
    exit: ExitClass::Usage,
    title: "no such database in the project config",
    explain: "A database run names one `[database.<name>]` table of `fastgate.toml`: the image, its \
settings, the migration inputs and the command that builds the template. The name given matches \
none. `fastgate config show` lists the project's databases.",
    next: Some("fastgate config show"),
};

pub const BAD_STATE: Code = Code {
    id: "FG7011",
    exit: ExitClass::CouldNotRun,
    title: "the broker's state in the home cannot be read",
    explain: "The home's `db/<identity>/` folder holds each server's record, password and lock. One of \
them is missing, unreadable or not in the shape this fastgate writes, so the broker does not guess \
which container or password is its own. `fastgate db gc --stop` removes the server and its \
record, and the next run starts it afresh.",
    next: Some("fastgate db status"),
};

pub const NO_PORT: Code = Code {
    id: "FG7012",
    exit: ExitClass::CouldNotRun,
    title: "no free loopback port for the test server",
    explain: "The broker publishes each server container on a loopback port it picks at random, \
because containerised clients reach the server on the host network only through a port \
published by number. Every port it tried was taken. Free some ports, or run again.",
    next: Some("fastgate db status"),
};

pub const DROP_FAILED: Code = Code {
    id: "FG7013",
    exit: ExitClass::CouldNotRun,
    title: "a database copy could not be dropped",
    explain: "A case's copy is dropped when the case ends. The drop failed, so the copy remains on \
the server. The case's own result stands, but the run reports this, because copies left behind fill \
the server. `fastgate db gc` drops them once their run has ended.",
    next: Some("fastgate db gc"),
};

pub const NO_START: Code = Code {
    id: "FG7015",
    exit: ExitClass::CouldNotRun,
    title: "the test command could not be started",
    explain: "A database run, or `wrap-db` for one case, starts the test command as its child. The \
program was not found, or the system refused to start it, so no test ran. Check the command's first \
word: it is looked up on `PATH` from the project root.",
    next: Some("fastgate db session --help"),
};

pub const CASE_NOT_RUN: Code = Code {
    id: "FG7016",
    exit: ExitClass::CouldNotRun,
    title: "a test case did not run on its own copy",
    explain: "Inside a database run, `fastgate wrap-db` gives each case its own copy. For this case \
the wrapper itself failed: the copy, the server, the run file or the `after-copy` hook. The test \
runner counted the case as a failed test, but its result is unknown, so the run exits 3, could not \
run. The cause names what failed; the case's record beside the run file holds it too.",
    next: Some("fastgate db status"),
};

pub const SERVER_FULL: Code = Code {
    id: "FG7017",
    exit: ExitClass::CouldNotRun,
    title: "the test server has no free connection",
    explain: "The broker's test server is running, but it refused a sign-in because every connection \
it allows is taken (SQLSTATE 53300). A full server is never taken for a stopped one, so nothing was \
replaced. Other runs hold the connections; wait for them, or raise `[db] max-connections` in the \
global config and stop the server with `fastgate db gc --stop` once no run holds it.",
    next: Some("fastgate db status"),
};

pub const NAME_TAKEN: Code = Code {
    id: "FG7018",
    exit: ExitClass::CouldNotRun,
    title: "a container the broker did not make holds its name",
    explain: "The broker names its server containers `fastgate-pg-<home>-<server>-<shard>`. A \
container with that name exists, and the broker did not create it in this start, so it is left \
alone: the broker never removes a container it cannot prove is its own. Look at it with \
`docker inspect <name>`, and remove it yourself if it is a leftover.",
    next: Some("docker ps -a --filter name=fastgate-pg-"),
};

pub const NOT_THE_COPY: Code = Code {
    id: "FG7019",
    exit: ExitClass::CouldNotRun,
    title: "a test's variable names a database other than its copy",
    explain: "Before a case starts, the broker removes every inherited `PG*` variable, \
`DATABASE_URL`, the run file and every variable holding a PostgreSQL URL. It then sets \
`DATABASE_URL` and libpq's variables to the case's copy, and expands the database's `env` for it. \
A configured variable whose URL, `PGHOST`, `PGPORT`, `PGDATABASE` or `PGUSER` names anything else \
stops the case before it runs, because a test that reaches another database can pass while testing \
nothing. Use the placeholders `{url}`, `{urls}` or `{base-url}` instead of a written URL.",
    next: Some("fastgate explain FG7019"),
};

pub const DOCKER_MEMORY: Code = Code {
    id: "FG7020",
    exit: ExitClass::CouldNotRun,
    title: "the test server does not fit in Docker's memory budget",
    explain: "The broker reserves the combined memory limits of its shards before creating any \
container. Existing broker containers on this Docker engine already reserve too much of the \
engine's capacity for the requested server. Wait for a server to retire or adjust the engine's \
memory or the broker's server budget.",
    next: Some("fastgate db status"),
};

pub const UNSUPPORTED_PLATFORM: Code = Code {
    id: "FG7021",
    exit: ExitClass::CouldNotRun,
    title: "the shared test database broker is unsupported on this platform",
    explain: "The broker requires authenticated local peer identity, migration input change \
watching, and a borrower retirement proof before deleting a test copy. Its Linux backend \
provides these capabilities.",
    next: Some("fastgate explain FG7021"),
};

pub const CASE_CONNECTIONS: Code = Code {
    id: "FG7022",
    exit: ExitClass::CouldNotRun,
    title: "a test case needed more database connections than it may hold",
    explain: "Each case of a target with a `database` signs in to its copy as a role of its own, \
whose connection limit is the database's `connections-per-case`, 16 unless the project sets it. \
The limit is the same on every machine: when the server has too few connections for every case \
that could run at once, fewer cases run at once. A case that opens more connections at once than \
its limit is refused by PostgreSQL (SQLSTATE 53300, `too many connections for role`), and a \
server with no free connection says `remaining connection slots are reserved` or `too many \
clients`. The case then tested nothing, so the target could not run. Set `connections-per-case` \
on the `[database.<name>]` to the most connections one case opens at once, such as its pool's \
size, or make the case open fewer. A server too small for one such case fails before any case \
starts; raise `[db] max-connections` in the global config then.",
    next: Some("fastgate explain FG7022"),
};

pub const NO_WORKER_ROOM: Code = Code {
    id: "FG7023",
    exit: ExitClass::CouldNotRun,
    title: "the servers of a pytest suite's workers do not fit in the run",
    explain: "A pytest suite whose workers each have a server of their own needs all of its \
smallest set at once, before its first case starts: two servers with their memory, or the `min` of \
its resource file's `copies`, and a thread for each worker. That is more than this run may ever have: the machine minus the reserve that `[reserve]` in the global config keeps \
free, and for a project with `[share]` its own cap. The cause names both amounts, and nothing was \
started. Raise the project's share or lower the reserve, or give each server less memory: \
`[db] memory` in the global config for a `[database.<name>]`, and `[resources] container-memory` \
there for a resource file, whose `copies` can also have a lower `min`. Several such suites in one \
run each need their own servers, so running fewer of them at once also helps.",
    next: Some("fastgate queue"),
};

pub const ALL: &[&Code] = &[
    &NO_DOCKER,
    &DOCKER_FAILED,
    &SERVER_NOT_READY,
    &SQL_FAILED,
    &NO_RUN_FILE,
    &BAD_RUN_FILE,
    &TEMPLATE_FAILED,
    &COPY_FAILED,
    &HOOK_FAILED,
    &UNKNOWN_DATABASE,
    &BAD_STATE,
    &NO_PORT,
    &DROP_FAILED,
    &NO_START,
    &CASE_NOT_RUN,
    &SERVER_FULL,
    &NAME_TAKEN,
    &NOT_THE_COPY,
    &DOCKER_MEMORY,
    &UNSUPPORTED_PLATFORM,
    &CASE_CONNECTIONS,
    &NO_WORKER_ROOM,
];
