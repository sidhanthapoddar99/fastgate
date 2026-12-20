//! A cause in one line, the same on every page that names it.

use crate::model::time::Time;
use fastgate_diag::cause::{Kind, Read, read};
use fastgate_status::{CausePlace, CauseState, CommandFailure, FailureCause};

/// A failure's kept lines, read. The page has no verdict of its own for it.
pub(crate) fn lines(cause: &[String]) -> Read {
    read(cause, None, None)
}

/// One failure of a run, read with fastgate's verdict on it.
pub(crate) fn failure(failure: &CommandFailure) -> Read {
    read(
        &failure.cause,
        Some(&failure.status),
        failure.why.as_deref(),
    )
}

/// A cause, read with its state now.
pub(crate) fn cause(cause: &FailureCause) -> Read {
    let status = (cause.now == CauseState::NotRun).then_some("not_run");
    read(&cause.cause, status, None)
}

/// What a person reads first: `assertion: create returns 201`. The kind is left out where it
/// says nothing that the row does not: a plain failure, or work that could not run. `None` when
/// the run kept no words.
pub(crate) fn said(read: &Read) -> Option<String> {
    let gist = read.gist.as_deref()?;
    Some(match read.kind {
        Kind::Failed | Kind::NotRun => gist.to_owned(),
        kind => format!("{}: {gist}", kind.word()),
    })
}

/// `projects::create_returns_201` without the path of modules before its own name.
pub(crate) fn short_test(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// What a person reads first of these lines. `None` when the run kept no text.
pub(crate) fn line(cause: &[String]) -> Option<String> {
    said(&lines(cause))
}

/// Why a test that has no cause of its own did not pass.
fn judged(why: &str) -> Option<&'static str> {
    Some(match why {
        "timed_out" => "it was stopped at its time limit",
        "over_budget" => "it passed, but took longer than its limit",
        "flaky" => "it passed only at a later try",
        "no_result" => "it gave no result",
        "no_time" => "it passed, but gave no time to hold against its limit",
        _ => return None,
    })
}

/// The cause of one failure. `None` when none was kept.
pub(crate) fn kept(f: &CommandFailure) -> Option<String> {
    let why = || judged(f.why.as_deref()?).map(str::to_owned);
    said(&failure(f)).or_else(why)
}

/// The cause of one failure, or that none was kept.
pub(crate) fn of(failure: &CommandFailure) -> String {
    kept(failure).unwrap_or_else(|| "its cause was not kept".into())
}

/// `src/a.rs:12` without its last number. `None` when it ends with none.
pub(crate) fn unnumbered(text: &str) -> Option<&str> {
    let (rest, number) = text.rsplit_once(':')?;
    let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    is_number.then_some(rest)
}

/// The file and the line, without the column: an editor opens it, and a person reads it.
pub(crate) fn place(location: &str) -> &str {
    let place = unnumbered(location).filter(|rest| unnumbered(rest).is_some());
    place.unwrap_or(location)
}

/// How the work of a cause stands in one worktree: its last failure and its last pass.
pub(crate) fn stood(time: &Time, place: &CausePlace) -> String {
    let when = |ms| super::moment(time, ms);
    if place.gone {
        return format!(
            "failed {}, and the worktree is gone now",
            when(place.last_ms)
        );
    }
    let commit = place.passed_commit.as_deref();
    let at = commit.map_or_else(String::new, |commit| {
        format!(" at commit {}", super::commit(commit))
    });
    let failed = when(place.last_ms);
    match place.passed_ms {
        Some(ms) if ms > place.last_ms => format!("failed {failed}, passed again {}{at}", when(ms)),
        Some(ms) => format!(
            "passed {}{at}, failed {failed}, and not passed since",
            when(ms)
        ),
        None => format!("failed {failed}, and no pass is kept"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_is_said_where_it_adds_to_the_words() {
        let one = |lines: &[&str]| line(&lines.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>());
        let equal = "assertion `left == right` failed";
        assert_eq!(
            one(&[
                &format!("{equal}: create returns 201"),
                "  left: 409",
                " right: 201"
            ]),
            Some("assertion: create returns 201".into())
        );
        assert_eq!(one(&["no space left"]), Some("no space left".into()));
        assert_eq!(one(&["", " "]), None);
    }

    #[test]
    fn a_test_is_named_by_its_own_name() {
        let long = "fastgate::integration execution::verdict_cache::interrupted::leaves_no_result";
        assert_eq!(short_test(long), "leaves_no_result");
        assert_eq!(
            short_test("sidebar: keeps its width"),
            "sidebar: keeps its width"
        );
        assert_eq!(short_test("case"), "case");
    }

    #[test]
    fn a_place_has_its_line_and_no_column() {
        assert_eq!(place("src/a.rs:12:5"), "src/a.rs:12");
        assert_eq!(place("src/a.rs:12"), "src/a.rs:12");
        assert_eq!(place(r"C:\a.rs:12:5"), r"C:\a.rs:12");
        assert_eq!(place(r"C:\a.rs:12"), r"C:\a.rs:12");
    }
}
