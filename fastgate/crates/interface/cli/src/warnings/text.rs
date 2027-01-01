//! Warnings in words. A line of a block never holds colour, because an agent reads it as it is.

use super::Warning;
use crate::frame::folder;
use crate::runview::{rows, verdict::single_line};
use fastgate_analytics::insights::track::{self, Source};
use fastgate_base::format;
use fastgate_diag::level;
use fastgate_status::Tracked;
use serde::Deserialize;
use serde_json::Value;

/// The open warnings that a run's or a gate's document holds.
pub(crate) fn of_document(doc: &Value) -> Vec<String> {
    let known = rows(doc, "warnings").filter_map(|one| Warning::deserialize(one).ok());
    lines(&known.collect::<Vec<_>>())
}

/// A block of lines: each warning with its cause and what to do, then how to ignore one.
pub(crate) fn lines(warnings: &[Warning]) -> Vec<String> {
    let mut lines: Vec<String> = warnings.iter().flat_map(of_one).collect();
    if warnings
        .iter()
        .any(|one| level::always_shown(&one.code).is_none())
    {
        let set = folder::command("fastgate improve set <ID> ignored --reason \"…\"");
        lines.push(format!(
            "to ignore a warning, ask the user first, then run: {set}"
        ));
    }
    lines
}

fn of_one(one: &Warning) -> [String; 3] {
    let cost = match (one.ignored_at, one.cost.map(format::cost)) {
        (Some(then), Some(now)) => format!(": ignored at {}, now {now}", format::cost(then)),
        (None, Some(now)) => format!(": {now}"),
        (_, None) => String::new(),
    };
    [
        format!(
            "warning {}  {}  {}{cost}",
            one.code,
            one.id,
            single_line(&one.subject)
        ),
        format!("  {}", single_line(&one.cause)),
        format!("  next: {}", single_line(&one.next)),
    ]
}

/// An ignored entry: what it is about, and who ignores it, since when and why.
pub(crate) fn ignored(entry: &Tracked) -> Option<String> {
    let entry = Some(entry).filter(|entry| entry.is_ignored())?;
    let subject = entry.subject().unwrap_or_default();
    let about = match track::source(&entry.key) {
        Some(Source::Code) => "every warning with this code".to_owned(),
        Some(Source::Insight) => format!("{subject}, {}", fastgate_analyze::to_do(&entry.key)),
        _ => subject.to_owned(),
    };
    let why = match &entry.ignored {
        Some(ignored) => {
            let by = ignored.by.as_deref().map(|by| format!("by {by} "));
            let by = by.unwrap_or_default();
            format!("{} ({by}on {})", ignored.reason, ignored.on)
        }
        // An older fastgate asked for no reason.
        None => "no reason was kept".to_owned(),
    };
    let (code, id) = (entry.code(), &entry.id);
    Some(single_line(&format!(
        "ignored {code}  {id}  {about}: {why}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::{Cost, level::Level};

    fn warning(code: &str, cost: Option<Cost>, ignored_at: Option<Cost>) -> Warning {
        Warning {
            id: "a1b2c3d4".into(),
            code: code.into(),
            level: Level::Warning,
            subject: "tools/gen.py".into(),
            cost,
            ignored_at,
            cause: "No boundary has the file.\nSo it is never checked.".into(),
            next: "fastgate explain FG2044".into(),
        }
    }

    #[test]
    fn a_block_has_three_lines_for_a_warning_and_one_on_how_to_ignore_one() {
        let said = lines(&[warning("FG2044", Some(Cost::Files(3)), None)]);
        assert_eq!(said[0], "warning FG2044  a1b2c3d4  tools/gen.py: 3 files");
        assert_eq!(
            said[1],
            "  No boundary has the file. So it is never checked."
        );
        assert_eq!(said[2], "  next: fastgate explain FG2044");
        assert!(
            said[3].contains("improve set <ID> ignored --reason"),
            "{}",
            said[3]
        );
        assert_eq!(said.len(), 4);
        assert!(lines(&[]).is_empty());
    }

    #[test]
    fn one_that_was_ignored_says_what_it_cost_then() {
        let (then, now) = (Cost::Bytes(2 << 30), Cost::Bytes(5 << 30));
        let said = lines(&[warning("FG6929", Some(now), Some(then))]);
        let want = "tools/gen.py: ignored at 2.0 GiB, now 5.0 GiB";
        assert!(said[0].ends_with(want), "{}", said[0]);
    }

    /// Nobody can ignore it, so the block offers no command for that.
    #[test]
    fn a_doubtful_result_alone_offers_no_way_to_ignore_it() {
        let said = lines(&[warning("FG2058", None, None)]);
        assert_eq!(said.len(), 3, "{said:?}");
        assert_eq!(said[0], "warning FG2058  a1b2c3d4  tools/gen.py");
    }
}
