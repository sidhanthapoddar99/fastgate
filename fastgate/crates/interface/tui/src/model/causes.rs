//! The causes of failures as rows. One broken file that stops several targets is kept once per
//! target, and it is one fault, so it is one row.

use crate::say::cause::{place, unnumbered};
use crate::theme::Role;
use fastgate_status::{CauseState, FailureCause};

/// One row: a cause, or the same compile error as several targets met it.
pub(crate) struct CauseRow {
    /// Met last first. Never empty.
    pub(crate) parts: Vec<FailureCause>,
}

impl CauseRow {
    /// The part that was met last: what opens and what is copied.
    pub(crate) fn newest(&self) -> &FailureCause {
        &self.parts[0]
    }

    /// The part that was met first, which knows the first commit.
    pub(crate) fn earliest(&self) -> &FailureCause {
        let first = self.parts.iter().min_by_key(|c| c.first_ms);
        first.unwrap_or(&self.parts[0])
    }

    /// The targets it stops, the one that met it last first.
    pub(crate) fn targets(&self) -> Vec<&str> {
        self.parts.iter().map(|c| c.target.as_str()).collect()
    }

    /// The worst state of its parts.
    pub(crate) fn now(&self) -> CauseState {
        let all = self.parts.iter().map(|c| c.now);
        all.min_by_key(|now| order(*now))
            .unwrap_or(CauseState::Gone)
    }

    /// How many commands met it, and whether that is all of them. One command can meet it in
    /// several targets and the document does not say which, so a folded row gives a floor.
    pub(crate) fn runs(&self) -> (u32, bool) {
        let most = self.parts.iter().map(|c| c.commands).max().unwrap_or(0);
        (most, self.parts.len() == 1)
    }

    pub(crate) fn tests(&self) -> u32 {
        self.parts.iter().map(|c| c.case_count).sum()
    }
}

/// From what needs a person most to what needs nobody.
pub(crate) fn order(now: CauseState) -> u8 {
    match now {
        CauseState::Failing => 0,
        CauseState::NotRun => 1,
        CauseState::Sometimes => 2,
        CauseState::Passes => 3,
        CauseState::Gone => 4,
    }
}

/// Its sign, its word and its colour.
pub(crate) fn state(now: CauseState) -> (&'static str, &'static str, Role) {
    match now {
        CauseState::Failing => ("✗", "failing", Role::Bad),
        CauseState::NotRun => ("!", "not run", Role::Warn),
        CauseState::Sometimes => ("~", "sometimes", Role::Warn),
        CauseState::Passes => ("✓", "passes now", Role::Ok),
        CauseState::Gone => ("–", "gone", Role::Dim),
    }
}

/// The path of `src/lib.rs:12:5`.
pub(crate) fn file(location: &str) -> &str {
    let place = place(location);
    unnumbered(place).unwrap_or(place)
}

/// Whether two causes are one fault: the same words in the same file of the same project. Words
/// alone are not enough, because "the command exited 1" in two targets is two faults.
fn one_fault(a: &FailureCause, b: &FailureCause) -> bool {
    let [at, bt] = [a, b].map(|c| c.location.as_deref().map(file));
    let same_file = at.is_some() && at == bt;
    a.project == b.project && !a.cause.is_empty() && a.cause == b.cause && same_file
}

/// The rows of these causes. Worst first, and in each state the one met last first.
pub(crate) fn cause_rows<'a>(causes: impl Iterator<Item = &'a FailureCause>) -> Vec<CauseRow> {
    let mut sorted: Vec<&FailureCause> = causes.collect();
    sorted.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then_with(|| a.key.cmp(&b.key)));
    let mut rows: Vec<CauseRow> = Vec::new();
    for cause in sorted {
        // Two faults of one target stay two rows, and a third target joins the same line first.
        let fits = |row: &CauseRow| {
            one_fault(&row.parts[0], cause) && row.parts.iter().all(|p| p.target != cause.target)
        };
        let same_line = |row: &CauseRow| row.parts[0].location == cause.location;
        let at = rows
            .iter()
            .position(|row| same_line(row) && fits(row))
            .or_else(|| rows.iter().position(fits));
        match at {
            Some(at) => rows[at].parts.push(cause.clone()),
            None => rows.push(CauseRow {
                parts: vec![cause.clone()],
            }),
        }
    }
    rows.sort_by_key(|row| order(row.now()));
    rows
}

/// How many rows fail now: what the page bar and the list's key number both say.
pub(crate) fn failing(rows: &[CauseRow]) -> usize {
    rows.iter()
        .filter(|row| row.now() == CauseState::Failing)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cause(target: &str, location: Option<&str>, line: &str, last_ms: i64) -> FailureCause {
        FailureCause {
            project: "harbor".into(),
            key: format!("{target} {location:?} {line}"),
            target: target.into(),
            location: location.map(Into::into),
            cause: vec![line.into()],
            now: CauseState::Passes,
            first_ms: last_ms - 10,
            first_commit: None,
            last_ms,
            first: None,
            commands: 2,
            last_command: String::new(),
            last: None,
            case_count: 0,
            cases: Vec::new(),
            rerun: None,
            log: None,
            places: Vec::new(),
        }
    }

    const CORE: Option<&str> = Some("crates/core/src/lib.rs:12:5");
    const ERROR: &str = "cannot find value `x` in this scope";

    #[test]
    fn one_error_that_stops_four_targets_is_one_row() {
        let mut causes = [
            cause("api", CORE, ERROR, 400),
            cause("web", CORE, ERROR, 300),
            cause("worker", Some("crates/core/src/lib.rs:14:1"), ERROR, 200),
            cause("cli", CORE, ERROR, 100),
        ];
        causes[2].now = CauseState::Failing;
        causes[3].commands = 7;
        let rows = cause_rows(causes.iter());
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.targets(), ["api", "web", "worker", "cli"]);
        assert_eq!(row.now(), CauseState::Failing, "the worst of them");
        assert_eq!((row.earliest().first_ms, row.newest().last_ms), (90, 400));
        assert_eq!(row.runs(), (7, false), "at least the most of one target");
        assert_eq!(row.newest().target, "api");
        assert_eq!(failing(&rows), 1);
    }

    #[test]
    fn the_same_words_in_two_files_are_two_rows() {
        let other = Some("crates/api/src/lib.rs:12:5");
        let causes = [cause("api", CORE, ERROR, 2), cause("web", other, ERROR, 1)];
        assert_eq!(cause_rows(causes.iter()).len(), 2);
    }

    #[test]
    fn a_command_that_exited_1_in_two_targets_is_two_rows() {
        let exited = "the command exited 1";
        let causes = [cause("api", None, exited, 2), cause("web", None, exited, 1)];
        assert_eq!(cause_rows(causes.iter()).len(), 2);
    }

    #[test]
    fn two_faults_of_one_target_stay_two_and_another_target_joins_its_own_line() {
        let later = Some("crates/core/src/lib.rs:90:1");
        let causes = [
            cause("api", later, ERROR, 3),
            cause("api", CORE, ERROR, 2),
            cause("web", CORE, ERROR, 1),
        ];
        let rows = cause_rows(causes.iter());
        let targets: Vec<_> = rows.iter().map(CauseRow::targets).collect();
        assert_eq!(targets, [vec!["api"], vec!["api", "web"]]);
    }

    #[test]
    fn what_fails_now_stands_before_what_passes_again() {
        let mut causes = [
            cause("a", None, "x", 30),
            cause("b", None, "y", 20),
            cause("c", None, "z", 10),
        ];
        causes[1].now = CauseState::NotRun;
        causes[2].now = CauseState::Failing;
        let rows = cause_rows(causes.iter());
        let order: Vec<_> = rows.iter().map(|r| r.newest().target.as_str()).collect();
        assert_eq!(order, ["c", "b", "a"]);
    }

    #[test]
    fn a_windows_path_keeps_its_drive() {
        assert_eq!(file(r"C:\core\lib.rs:12:5"), r"C:\core\lib.rs");
        assert_eq!(file("src/lib.rs"), "src/lib.rs");
        assert_eq!(file("tests/a.py:7"), "tests/a.py");
    }
}
