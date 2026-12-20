//! A case of a target with a database that PostgreSQL refused a connection, because the case or
//! the server already held as many as it may. The project's own message for it names only what
//! could not start, so the server's line, the case's limit and the key that raises it are the
//! cause, and the case tested nothing.

use crate::case::{CaseResult, Reported};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_workspace::config::Run;
use std::collections::BTreeSet;

/// How PostgreSQL words SQLSTATE 53300, `too_many_connections`, for the role a case signs in as.
const ROLE: &str = "too many connections for role";

/// How it words the same refusal for a database or for the whole server.
const SERVER: [&str; 3] = [
    "too many connections for database",
    "remaining connection slots are reserved",
    "sorry, too many clients already",
];

/// The longest line of a case's output that the cause repeats, in characters.
const LONGEST: usize = 300;

/// The fault of the first failed case in `rows` whose output holds the server's refusal, with how
/// many more cases met it. `None` when the target has no database or no case met it.
pub(crate) fn fault<'a>(
    run: &Run,
    rows: impl IntoIterator<Item = &'a CaseResult>,
) -> Option<Diagnostic> {
    let (database, per_case) = (run.database.as_deref()?, run.connections_per_case?);
    let mut seen = BTreeSet::new();
    let mut met = rows
        .into_iter()
        .filter(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut))
        .filter(|row| seen.insert(&row.id))
        .filter_map(|row| refused(row).map(|line| (row, line)));
    let ((first, (line, by_role)), more) = (met.next()?, met.count());
    let mut fault = Diagnostic::error(
        &code::CASE_CONNECTIONS,
        format!(
            "case `{}` was refused a database connection: {line}",
            first.id
        ),
    );
    fault = fault.note(if by_role {
        format!(
            "each case of the database `{database}` may hold {per_case} connections at once; \
             set `connections-per-case` on `[database.{database}]` to the most one case opens \
             at once, such as its pool's size"
        )
    } else {
        "the test server had no free connection; raise `[db] max-connections` in the global \
         config, then stop the server with `fastgate db gc --stop`"
            .to_owned()
    });
    if more > 0 {
        fault = fault.note(format!("{more} more case(s) were refused the same way"));
    }
    Some(fault)
}

/// The line of the case's output or message that holds a refusal, and whether it was its role's.
fn refused(row: &CaseResult) -> Option<(String, bool)> {
    let text = [
        row.output.as_str(),
        row.message.as_deref().unwrap_or_default(),
    ];
    text.into_iter().flat_map(str::lines).find_map(|line| {
        let by_role = line.contains(ROLE);
        (by_role || SERVER.iter().any(|said| line.contains(said))).then(|| (cut(line), by_role))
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
