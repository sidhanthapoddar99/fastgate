//! A cause in one line, the same on every page that names it.

use crate::model::time::Time;
use fastgate_status::{CausePlace, CommandFailure};

/// What an assertion says before its own words: `assertion `left == right` failed`.
const ASSERTION: &str = "assertion `left ";

/// What comes before the path of the log in a cause that names it.
const LOG: &str = "; see ";

/// A cause without the path of its log, because the page says where the log is. The path can
/// hold spaces, so it goes on to the end.
fn without_log(text: &str) -> &str {
    let path = |rest: &str| rest.starts_with(['/', '~', '\\']) || rest.get(1..3) == Some(":\\");
    match text.rsplit_once(LOG) {
        Some((said, rest)) if path(rest) => said,
        _ => text,
    }
}

/// What a person reads first. The two values of an assertion stand in the same line, because
/// they say more than the name of the check. `None` when the run kept no text.
pub(crate) fn line(cause: &[String]) -> Option<String> {
    let first = cause.iter().map(|l| l.trim()).find(|l| !l.is_empty())?;
    Some(compared(first, cause).unwrap_or_else(|| without_log(first).to_owned()))
}

/// Whether [`line`] holds all that the cause says.
pub(crate) fn is_whole(cause: &[String]) -> bool {
    let mut told = cause.iter().map(|l| l.trim()).filter(|l| !l.is_empty());
    let first = told.next();
    match told.count() {
        0 => true,
        2 => first.is_some_and(|first| compared(first, cause).is_some()),
        _ => false,
    }
}

/// `create returns 201 (left 409, right 201)`.
fn compared(first: &str, cause: &[String]) -> Option<String> {
    let (sign, said) = first.strip_prefix(ASSERTION)?.split_once("` failed")?;
    let value = |name: &str| {
        let mut lines = cause.iter().map(|l| l.trim());
        lines.find_map(|l| l.strip_prefix(name)).map(str::trim)
    };
    let (left, right) = (value("left:")?, value("right:")?);
    let said = said.trim_start_matches(':').trim();
    match said {
        "" if sign == "== right" => Some(format!("left {left}, right {right}")),
        "" => None,
        _ => Some(format!("{said} (left {left}, right {right})")),
    }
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
pub(crate) fn kept(failure: &CommandFailure) -> Option<String> {
    let why = || judged(failure.why.as_deref()?).map(str::to_owned);
    line(&failure.cause).or_else(why)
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

    fn said(lines: &[&str]) -> (Option<String>, bool) {
        let lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
        (line(&lines), is_whole(&lines))
    }

    #[test]
    fn two_values_say_more_than_the_name_of_the_check() {
        let equal = "assertion `left == right` failed";
        let other = "assertion `left != right` failed";
        let one = |text: &str| Some(text.to_owned());
        assert_eq!(
            said(&[
                &format!("{equal}: create returns 201"),
                "  left: 409",
                " right: 201"
            ]),
            (one("create returns 201 (left 409, right 201)"), true)
        );
        assert_eq!(
            said(&[equal, "  left: 3", " right: 4"]),
            (one("left 3, right 4"), true)
        );
        // `left 3, right 3` would say nothing of what is wrong.
        assert_eq!(
            said(&[other, "  left: 3", " right: 3"]),
            (one(other), false)
        );
        assert_eq!(said(&[equal, "  left: 3"]), (one(equal), false));
    }

    #[test]
    fn the_path_of_the_log_is_not_part_of_a_cause() {
        let one = |text: &str| Some(text.to_owned());
        let missing = "`no-such-tool` could not be executed";
        for log in ["/home/dev/my logs/a.log", "~/a.log", r"C:\logs\a.log"] {
            assert_eq!(
                said(&[&format!("{missing}; see {log}")]),
                (one(missing), true)
            );
        }
        let advice = "the port is taken; see the README";
        assert_eq!(said(&[advice]), (one(advice), true));
    }

    #[test]
    fn other_words_stay_as_they_are() {
        let one = |text: &str| Some(text.to_owned());
        assert_eq!(
            said(&["", "  no space left  "]),
            (one("no space left"), true)
        );
        assert_eq!(
            said(&["it differs", "left: 1", "right: 2"]),
            (one("it differs"), false)
        );
        assert_eq!(said(&["", " "]), (None, true));
    }

    #[test]
    fn a_place_has_its_line_and_no_column() {
        assert_eq!(place("src/a.rs:12:5"), "src/a.rs:12");
        assert_eq!(place("src/a.rs:12"), "src/a.rs:12");
        assert_eq!(place(r"C:\a.rs:12:5"), r"C:\a.rs:12");
        assert_eq!(place(r"C:\a.rs:12"), r"C:\a.rs:12");
    }
}
