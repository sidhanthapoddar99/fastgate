//! The codes of the PostgreSQL that fastgate once had built in, `FG7001` to `FG7022` and `FG8017`.
//! A database is a service like any other now, so no command raises them.

use crate::{Code, ExitClass};

/// One of these codes. Each had a next step of its own, in a command that is gone with it.
const fn code(
    id: &'static str,
    exit: ExitClass,
    title: &'static str,
    explain: &'static str,
) -> Code {
    Code {
        id,
        exit,
        title,
        explain,
        next: Some("fastgate resources status"),
    }
}

macro_rules! meant {
    ($what:literal) => {
        concat!(
            "Retired. fastgate no longer reports this code, and its id is never given to another \
             problem. Before it retired it meant this:\n\n",
            $what
        )
    };
}

pub(super) const ALL: &[Code] = &[
    code(
        "FG7001",
        ExitClass::CouldNotRun,
        "Docker is not available",
        meant!(
            "The built-in test databases ran as Docker containers. `docker` was not on `PATH`, or \
             its daemon did not answer, so no server could be started or reached."
        ),
    ),
    code(
        "FG7002",
        ExitClass::CouldNotRun,
        "a Docker command failed",
        meant!(
            "fastgate asked `docker` to start, find or remove the server of a test database, and \
             the command failed. Its output was in the notes."
        ),
    ),
    code(
        "FG7003",
        ExitClass::CouldNotRun,
        "the test server did not accept connections in time",
        meant!(
            "The server of a test database did not answer a query within the wait. It had \
             crashed, or the machine was too loaded to start it."
        ),
    ),
    code(
        "FG7004",
        ExitClass::CouldNotRun,
        "the test server refused a broker statement",
        meant!(
            "The server of a test database refused a statement that creates, records or drops a \
             copy, or the connection broke. The cause named the server's own message."
        ),
    ),
    code(
        "FG7005",
        ExitClass::Usage,
        "no database run is active here",
        meant!(
            "A command that makes or drops one copy of a test database ran outside a database \
             run, so there was no server to make the copy on."
        ),
    ),
    code(
        "FG7006",
        ExitClass::CouldNotRun,
        "the database run file cannot be read",
        meant!(
            "The file that told a test command its server and its template was missing, \
             unreadable or written by another version of fastgate."
        ),
    ),
    code(
        "FG7007",
        ExitClass::CouldNotRun,
        "the template could not be built",
        meant!(
            "The project's own command that migrates a template, from which every copy started, \
             exited non-zero, or its result could not be sealed. No partly migrated database was \
             ever used."
        ),
    ),
    code(
        "FG7008",
        ExitClass::CouldNotRun,
        "a database copy could not be made",
        meant!(
            "The copy of a test database for one case could not be made, so the case did not run. \
             A template in use, or a server out of connections or memory, was the usual reason."
        ),
    ),
    code(
        "FG7009",
        ExitClass::CouldNotRun,
        "a database hook failed",
        meant!(
            "The project's hook that prepares a copy for a case, or the one that cleans up before \
             the copy goes, exited non-zero."
        ),
    ),
    code(
        "FG7010",
        ExitClass::Usage,
        "no such database in the project config",
        meant!("A database run named a database that the project's config did not have."),
    ),
    code(
        "FG7011",
        ExitClass::CouldNotRun,
        "the broker's state in the home cannot be read",
        meant!(
            "The record, the password or the lock of a test server in the home was missing or \
             unreadable, so fastgate did not guess which container was its own. A service that a \
             run left for another home had this code too, and has FG8040 now."
        ),
    ),
    code(
        "FG7012",
        ExitClass::CouldNotRun,
        "no free loopback port for the test server",
        meant!(
            "Every port between 41000 and 49000 that fastgate tried for a test server was taken."
        ),
    ),
    code(
        "FG7013",
        ExitClass::CouldNotRun,
        "a database copy could not be dropped",
        meant!(
            "The copy of a case could not be dropped, so it stayed on the test server. The case's \
             own result stood."
        ),
    ),
    code(
        "FG7015",
        ExitClass::CouldNotRun,
        "the test command could not be started",
        meant!(
            "The program of a test command that needed a database was not found, or the system \
             refused to start it, so no test ran."
        ),
    ),
    code(
        "FG7016",
        ExitClass::CouldNotRun,
        "a test case did not run on its own copy",
        meant!(
            "A case got no copy of its own, because the copy, the server or a hook failed. The \
             test runner counted it as failed, but its result was unknown, so the run exited 3."
        ),
    ),
    code(
        "FG7017",
        ExitClass::CouldNotRun,
        "the test server has no free connection",
        meant!(
            "Every connection of the test server was taken, so it refused a sign-in. Other runs \
             held them."
        ),
    ),
    code(
        "FG7018",
        ExitClass::CouldNotRun,
        "a container the broker did not make holds its name",
        meant!(
            "A container had the name of a test server, and fastgate had not made it, so it left \
             it alone."
        ),
    ),
    code(
        "FG7019",
        ExitClass::CouldNotRun,
        "a test's variable names a database other than its copy",
        meant!(
            "A variable of a case named another server or database than the case's own copy. The \
             case was stopped before it ran, because a test that reaches another database can \
             pass while testing nothing."
        ),
    ),
    code(
        "FG7020",
        ExitClass::CouldNotRun,
        "the test server does not fit in Docker's memory budget",
        meant!(
            "The test servers that already ran on this Docker left too little of its memory for \
             one more."
        ),
    ),
    code(
        "FG7021",
        ExitClass::CouldNotRun,
        "the shared test database broker is unsupported on this platform",
        meant!("The built-in test databases needed ways of the system that only Linux has."),
    ),
    code(
        "FG7022",
        ExitClass::CouldNotRun,
        "a test case needed more database connections than it may hold",
        meant!(
            "A case opened more connections at once than its copy allowed, or the test server had \
             none left, so the case tested nothing."
        ),
    ),
    code(
        "FG8017",
        ExitClass::Usage,
        "a connection pool's name or count is malformed",
        meant!(
            "A run claimed connections of a test server from the queue. The pool's name must be \
             letters, digits and `._:-`, and a run claimed at least one connection per thread."
        ),
    ),
];
