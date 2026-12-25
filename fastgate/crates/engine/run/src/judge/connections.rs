//! A case of a target with a database whose connection the test server refused, because the
//! case or the server already held as many as it may. The server's own log is the authority: the
//! refusal of the case's own copy while it ran, read once the case failed. The project's message
//! names only what could not start, so the server's line, the case's limit and the key that raises
//! it are the cause, and the case tested nothing. A case's output is never read for a refusal,
//! because a test's name or its other text can look like one.

use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_workspace::config::Run;

/// The longest server line the cause repeats, in characters.
const LONGEST: usize = 300;

/// Whose limit a refusal met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The case's role, so `connections-per-case`.
    Role,
    /// The database's or the server's, so `[db] max-connections`.
    Server,
}

/// FG7022 for the case `id` of `run`, refused as the server's `line` says.
pub(crate) fn case_fault(run: &Run, id: &str, line: &str, refusal: Refusal) -> Option<Diagnostic> {
    let (database, per_case) = (run.database.as_deref()?, run.connections_per_case?);
    let fault = Diagnostic::error(
        &code::CASE_CONNECTIONS,
        format!(
            "case `{id}` was refused a database connection: {}",
            cut(line)
        ),
    );
    Some(match refusal {
        Refusal::Role => fault.note(format!(
            "each case of the database `{database}` may hold {per_case} connections at once; set \
             `connections-per-case` on `[database.{database}]` to the most one case opens at \
             once, such as its pool's size"
        )),
        Refusal::Server => fault.note(
            "the test server had no free connection; raise `[db] max-connections` in the global \
             config, then stop the server with `fastgate db gc --stop`",
        ),
    })
}

fn cut(line: &str) -> String {
    let line = line.trim();
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}
