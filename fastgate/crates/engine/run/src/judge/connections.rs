//! A case of a target with a database that PostgreSQL refused a connection, because the case or
//! the server already held as many as it may. The project's own message for it names only what
//! could not start, so the server's line, the case's limit and the key that raises it are the
//! cause, and the case tested nothing.

use crate::case::{CaseResult, Reported};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_workspace::config::Run;
use std::collections::BTreeSet;

/// How PostgreSQL words SQLSTATE 53300, `too_many_connections`, for the role a case signs in as,
/// in its English messages.
const ROLE: &str = "too many connections for role";

/// How it words the same refusal for a database or for the whole server.
const SERVER: [&str; 3] = [
    "too many connections for database",
    "remaining connection slots are reserved",
    "sorry, too many clients already",
];

/// The refusal's SQLSTATE, which a client shows whatever language the server speaks, and the
/// condition's name, which drivers use for its error class.
const CODE: &str = "53300";
const CONDITION: [&str; 2] = ["too_many_connections", "toomanyconnections"];

/// The longest line of a case's output that the cause repeats, in characters.
const LONGEST: usize = 300;

/// Whose limit a refusal met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The case's role, so `connections-per-case`.
    Role,
    /// The database's or the server's, so `[db] max-connections`.
    Server,
    /// One of the two: the client showed only the SQLSTATE.
    Either,
}

/// The fault of the first failed case in `rows` whose output holds the server's refusal, with how
/// many more cases met it. `None` when the target has no database or no case met it. `rows` may
/// hold a case twice, as a report's row and as the row streamed while it ran, which keeps more of
/// its output; a case counts once.
pub(crate) fn fault<'a>(
    run: &Run,
    rows: impl IntoIterator<Item = &'a CaseResult>,
) -> Option<Diagnostic> {
    run.database.as_ref()?;
    let mut seen = BTreeSet::new();
    let mut met = rows
        .into_iter()
        .filter(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut))
        .filter_map(|row| refused(row).map(|line| (row, line)))
        .filter(|(row, _)| seen.insert(&row.id));
    let ((first, (line, refusal)), more) = (met.next()?, met.count());
    let mut fault = case_fault(run, &first.id.0, &line, refusal)?;
    if more > 0 {
        fault = fault.note(format!("{more} more case(s) were refused the same way"));
    }
    Some(fault)
}

/// FG7022 for the case `id` of `run`, refused as `line` says.
pub(crate) fn case_fault(run: &Run, id: &str, line: &str, refusal: Refusal) -> Option<Diagnostic> {
    let (database, per_case) = (run.database.as_deref()?, run.connections_per_case?);
    let role = format!(
        "each case of the database `{database}` may hold {per_case} connections at once; set \
         `connections-per-case` on `[database.{database}]` to the most one case opens at once, \
         such as its pool's size"
    );
    let server = "the test server had no free connection; raise `[db] max-connections` in the \
                  global config, then stop the server with `fastgate db gc --stop`";
    let fault = Diagnostic::error(
        &code::CASE_CONNECTIONS,
        format!("case `{id}` was refused a database connection: {line}"),
    );
    Some(match refusal {
        Refusal::Role => fault.note(role),
        Refusal::Server => fault.note(server),
        Refusal::Either => fault
            .note("the client showed only SQLSTATE 53300, which PostgreSQL gives for both limits")
            .note(role)
            .note(server),
    })
}

/// The line of the case's output or message that holds a refusal, and whose limit it met.
fn refused(row: &CaseResult) -> Option<(String, Refusal)> {
    let text = [
        row.output.as_str(),
        row.message.as_deref().unwrap_or_default(),
    ];
    text.into_iter()
        .flat_map(str::lines)
        .find_map(|line| refusal(line).map(|met| (cut(line), met)))
}

/// Whose limit `line` says a connection met, when it reports SQLSTATE 53300.
pub(crate) fn refusal(line: &str) -> Option<Refusal> {
    if line.contains(ROLE) {
        return Some(Refusal::Role);
    }
    if SERVER.iter().any(|said| line.contains(said)) {
        return Some(Refusal::Server);
    }
    let lower = line.to_ascii_lowercase();
    let named = CONDITION.iter().any(|name| lower.contains(name));
    (named || code_shown(&lower)).then_some(Refusal::Either)
}

/// The labels a client puts right before an SQLSTATE it shows.
const LABELS: [&str; 3] = ["sqlstate", "code", "pgcode"];

/// Whether `lower` shows the code 53300 as an SQLSTATE: the five digits alone, not part of a
/// longer number, right after a label such as `SQLSTATE` or `code:`, with only spaces, quotes,
/// brackets, `:` or `=` between. A number the line shows for another reason is no code.
fn code_shown(lower: &str) -> bool {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    lower.match_indices(CODE).any(|(at, _)| {
        let (before, after) = (&lower[..at], &lower[at + CODE.len()..]);
        if digit(before.chars().next_back()) || digit(after.chars().next()) {
            return false;
        }
        let label = before.trim_end_matches([' ', '\t', ':', '=', '\'', '"', '`', '(', '[', '{']);
        LABELS.iter().any(|name| {
            label.strip_suffix(name).is_some_and(|rest| {
                !rest
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        })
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
    use crate::case::CaseId;

    fn failed(id: &str, output: &str) -> CaseResult {
        let mut row = CaseResult::new(CaseId(id.into()), Reported::Failed, None);
        row.output = output.into();
        row.message = Some("The schema baseline could not initialize".into());
        row
    }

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

    fn run(database: Option<&str>) -> Run {
        let run = loaded(database.is_some(), None);
        assert_eq!(run.database.as_deref(), database);
        run
    }

    #[test]
    fn a_target_takes_its_databases_declared_connections_or_the_default() {
        assert_eq!(loaded(true, None).connections_per_case, Some(16));
        assert_eq!(loaded(true, Some(40)).connections_per_case, Some(40));
        assert_eq!(loaded(false, None).connections_per_case, None);
    }

    #[test]
    fn a_refused_role_is_the_cause_with_its_limit_and_key() {
        let role = "thread 'x' panicked\nFATAL:  too many connections for role \"fgc_ab12\"\nmore";
        let rows = [
            failed("a", "assertion failed"),
            failed("b", role),
            failed("c", role),
            failed("b", role),
        ];
        let fault = fault(&run(Some("main")), &rows).expect("a fault");
        assert_eq!(fault.code.id, "FG7022");
        assert_eq!(
            fault.cause,
            "case `b` was refused a database connection: \
             FATAL:  too many connections for role \"fgc_ab12\""
        );
        assert!(
            fault.notes[0].contains("may hold 16 connections"),
            "{fault:?}"
        );
        assert!(
            fault.notes[0].contains("`connections-per-case` on `[database.main]`"),
            "{fault:?}"
        );
        assert_eq!(fault.notes[1], "1 more case(s) were refused the same way");
    }

    #[test]
    fn a_full_server_names_its_own_setting() {
        let full = "FATAL: remaining connection slots are reserved for roles with the SUPERUSER \
                    attribute";
        let fault = fault(&run(Some("main")), &[failed("a", full)]).expect("a fault");
        assert!(fault.notes[0].contains("[db] max-connections"), "{fault:?}");
    }

    /// A server or client that speaks another language words the refusal its own way, but every
    /// client shows its SQLSTATE or its condition's name.
    #[test]
    fn a_refusal_in_another_language_is_found_by_its_code() {
        let shown = [
            "FATAL: demasiadas conexiones para el rol «fgc_ab12» (SQLSTATE 53300)",
            "error: zu viele Verbindungen für Rolle »fgc_ab12« { code: '53300' }",
            "psycopg.errors: pgcode=53300",
            "{\"sqlState\":\"53300\",\"message\":\"trop de connexions\"}",
            "asyncpg.exceptions.TooManyConnectionsError: trop de connexions",
        ];
        for line in shown {
            let fault = fault(&run(Some("main")), &[failed("a", line)]).expect(line);
            assert_eq!(fault.code.id, "FG7022", "{line}");
            assert!(
                fault
                    .notes
                    .iter()
                    .any(|n| n.contains("connections-per-case"))
            );
            assert!(
                fault
                    .notes
                    .iter()
                    .any(|n| n.contains("[db] max-connections"))
            );
        }
        for other in [
            "took 53300 ms",
            "code 153300",
            "SQLSTATE 533001",
            "port 53300",
            "decode failed on port 53300",
            "code 1, port 53300",
            "barcode 53300",
            "SQLSTATE 23505 for value 53300",
        ] {
            assert!(
                fault(&run(Some("main")), &[failed("a", other)]).is_none(),
                "{other}"
            );
        }
    }

    /// A report's row can keep less of a case's output than the row streamed while it ran; the
    /// refusal in either counts, once.
    #[test]
    fn a_refusal_kept_only_in_the_streamed_row_counts_once() {
        let report = failed("b", "the baseline did not start");
        let streamed = failed("b", "FATAL:  too many connections for role \"fgc_ab12\"");
        let fault = fault(&run(Some("main")), [&report, &streamed, &streamed]).expect("found");
        assert!(fault.cause.contains("too many connections for role"));
        assert_eq!(fault.notes.len(), 1, "{fault:?}");
    }

    #[test]
    fn a_passed_case_or_a_target_without_a_database_has_no_fault() {
        let role = "too many connections for role \"fgc_ab12\"";
        assert!(fault(&run(None), &[failed("a", role)]).is_none());
        let mut passed = failed("a", role);
        passed.reported = Reported::Passed;
        assert!(fault(&run(Some("main")), &[passed]).is_none());
        assert!(fault(&run(Some("main")), &[failed("a", "other")]).is_none());
    }
}
