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

#[cfg(test)]
mod tests {
    use super::*;

    /// The run of a command target, with the database `main` when `database`, which sets
    /// `per_case` when given.
    fn loaded(database: bool, per_case: Option<u32>) -> Run {
        use fastgate_workspace::config::{Find, LoadOptions, load};
        let dir = tempfile::tempdir().expect("project");
        let file = dir.path().join("fastgate.toml");
        let mut text = "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\n\
                        runner = 'command'\ncommand = ['true']\n"
            .to_owned();
        if database {
            text.push_str(
                "database = 'main'\n[database.main]\nimage = 'postgres:19'\n\
                           schemas = ['test_main']\ninputs = ['db/*.sql']\n\
                           build-template = ['sh', 'build.sh']\n",
            );
        }
        if let Some(n) = per_case {
            text.push_str(&format!("connections-per-case = {n}\n"));
        }
        fastgate_workspace::config::migrate::write_test_project(&file, text).expect("config");
        let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("loads");
        loaded.config.runs["t"].clone()
    }

    #[test]
    fn a_target_takes_its_databases_declared_connections_or_the_default() {
        assert_eq!(loaded(true, None).connections_per_case, Some(16));
        assert_eq!(loaded(true, Some(40)).connections_per_case, Some(40));
        assert_eq!(loaded(false, None).connections_per_case, None);
    }

    #[test]
    fn a_refusal_names_the_limit_it_met_and_its_key() {
        let line = "1766224801.200 [42] 53300 fgc_ab12 FATAL:  too many connections for role";
        let run = loaded(true, None);
        let role = case_fault(&run, "b", line, Refusal::Role).expect("a fault");
        assert_eq!(role.code.id, "FG7022");
        assert!(
            role.cause
                .starts_with("case `b` was refused a database connection: ")
        );
        assert!(
            role.notes[0].contains("may hold 16 connections"),
            "{role:?}"
        );
        assert!(role.notes[0].contains("`connections-per-case` on `[database.main]`"));
        let server = case_fault(&run, "b", line, Refusal::Server).expect("a fault");
        assert!(
            server.notes[0].contains("[db] max-connections"),
            "{server:?}"
        );
        assert!(case_fault(&loaded(false, None), "b", line, Refusal::Role).is_none());
    }
}
