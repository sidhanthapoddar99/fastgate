//! The table `fastgate improve` prints.

use super::Row;
use fastgate_analytics::insights::track;
use fastgate_analyze::NoTime;
use fastgate_base::format::duration;
use fastgate_status::{ShownBy, Tracked};
use std::fmt::Write as _;

/// One line per suggestion: its id, status, what it can win, how many refreshes saw it, its first and last run, and
/// what to change. One the last gate no longer found shows its key. The closed ones stand apart,
/// after those still open. `mine` is the version that is installed.
pub(super) fn text(rows: &[Row], mine: &str) -> String {
    if rows.is_empty() {
        return "no suggestions yet: each `fastgate gate` stores what it finds\n".into();
    }
    let runs = |row: &Row| [&row.tracked.first, &row.tracked.last].map(|by| named(by.as_ref()));
    let wide = rows.iter().flat_map(runs).map(|run| run.len());
    let wide = wide.max().unwrap_or(0).max("first run".len());
    let mut body = format!(
        "{:<8}  {:<13}  {:>8}  {:>5}  {:<wide$}  {:<wide$}  suggestion\n",
        "id", "status", "time", "seen", "first run", "last run"
    );
    let (closed, open): (Vec<&Row>, _) = rows.iter().partition(|row| closed(&row.tracked.status));
    for (at, row) in open.iter().chain(&closed).enumerate() {
        if at == open.len() {
            body.push_str("closed:\n");
        }
        let Row {
            tracked,
            message,
            time_ms,
            no_time,
        } = row;
        let time = match (time_ms, no_time) {
            (Some(time), _) => duration(*time),
            (None, Some(NoTime::Closed)) => "-".to_owned(),
            (None, Some(NoTime::Older)) => "older".to_owned(),
            (None, Some(NoTime::Unknown) | None) => "unknown".to_owned(),
        };
        let said = message.as_deref().map_or(tracked.key.as_str(), headline);
        let [first, last] = runs(row);
        let _ = writeln!(
            body,
            "{:<8}  {:<13}  {time:>8}  {:>5}  {first:<wide$}  {last:<wide$}  {said}{}",
            tracked.id,
            tracked.status,
            tracked.seen,
            gone(tracked)
        );
    }
    if rows.iter().any(|row| row.time_ms.is_some()) {
        body.push_str(TIME);
    }
    if rows.iter().any(|row| row.no_time == Some(NoTime::Older)) {
        body.push_str(OLDER);
    }
    body.push_str(&not_looked(&open, mine));
    body
}

const TIME: &str = "time: what the runs of the last 7 days could win by it at most; suggestions about one target share one time. `fastgate analyze` shows what else cost time\n";

const OLDER: &str = "older: its target got slower before the last 7 days. `fastgate analyze trend <target> --since 30d` shows when\n";

/// The version and the ID of a run, as the table shows them.
fn named(by: Option<&ShownBy>) -> String {
    match by {
        Some(by) => {
            let id = by.short_id.as_deref().unwrap_or("not kept");
            format!("{} {id}", by.fastgate)
        }
        None => "unknown".into(),
    }
}

pub(super) fn closed(status: &str) -> bool {
    matches!(status, "fixed" | "dropped" | track::GONE)
}

/// Which version no longer finds one that is gone.
fn gone(tracked: &Tracked) -> String {
    let version = tracked.set.as_ref().and_then(|set| set.fastgate.as_ref());
    match version.filter(|_| tracked.status == track::GONE) {
        Some(version) => format!(" (fastgate {version} does not find it any more)"),
        None => String::new(),
    }
}

/// Says that the installed version has not looked yet, when all the open ones are of others.
fn not_looked(open: &[&Row], mine: &str) -> String {
    let mut found = open.iter().filter_map(|row| row.tracked.last.as_ref());
    match open.is_empty() || found.any(|by| by.fastgate == mine) {
        true => String::new(),
        false => format!("fastgate {mine} looks when the next run ends\n"),
    }
}

/// The first sentence of a suggestion, which says what to change.
fn headline(message: &str) -> &str {
    message.split_once(". ").map_or(message, |(first, _)| first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_status::StatusSet;

    const FIRST: &str = "0a1b2c3d4e5f";

    fn row(status: &str, message: Option<&str>) -> Row {
        let by = |fastgate: &str, short_id: Option<&str>| {
            Some(ShownBy {
                fastgate: fastgate.into(),
                short_id: short_id.map(str::to_owned),
            })
        };
        Row {
            tracked: Tracked {
                key: "FG6918:test:cli-tests:".into(),
                id: "1a2b3c4d".into(),
                status: status.into(),
                seen: 12,
                missing: 0,
                first_ms: 1,
                first: by("1.0.0", None),
                last_seen_ms: Some(2),
                last: by("1.1.0", Some(FIRST)),
                set: Some(StatusSet {
                    by: "fastgate".into(),
                    at_ms: 3,
                    fastgate: Some("2.0.0".into()),
                }),
            },
            message: message.map(str::to_owned),
            time_ms: Some(90_000),
            no_time: None,
        }
    }

    #[test]
    fn each_suggestion_is_one_line_with_its_status_its_runs_and_what_it_says() {
        let rows = [
            row("in-progress", None),
            row("in-progress", Some("Split it. It is long.")),
        ];
        let said = text(&rows, "1.1.0");
        for what in ["FG6918:test:cli-tests:", "Split it"] {
            let line = format!(
                "1a2b3c4d  in-progress       1m30s     12  1.0.0 not kept      1.1.0 {FIRST}  {what}\n"
            );
            assert!(said.contains(&line), "{line}\n{said}");
        }
        assert!(
            !said.contains("closed") && !said.contains("looks when"),
            "{said}"
        );
        let unknown = Row {
            tracked: Tracked {
                first: None,
                ..row("fixed", None).tracked
            },
            message: None,
            time_ms: None,
            no_time: Some(NoTime::Unknown),
        };
        assert!(text(&[unknown], "1.1.0").contains("   unknown     12  unknown  "));
        assert!(text(&[], "1.1.0").starts_with("no suggestions yet"));
    }

    #[test]
    fn the_closed_ones_come_last_and_one_that_is_gone_names_the_version() {
        let rows = [
            row("gone", None),
            row("fixed", None),
            row("not-started", Some("Split it.")),
        ];
        let said = text(&rows, "2.0.0");
        let at = |what: &str| said.find(what).unwrap_or_else(|| panic!("{what}: {said}"));
        assert!(
            at("Split it") < at("closed:\n") && at("closed:\n") < at("gone"),
            "{said}"
        );
        assert_eq!(
            said.matches("does not find it any more").count(),
            1,
            "{said}"
        );
        assert!(at("(fastgate 2.0.0 does not find it any more)") > 0);
        assert!(
            said.ends_with("fastgate 2.0.0 looks when the next run ends\n"),
            "{said}"
        );
    }
}
