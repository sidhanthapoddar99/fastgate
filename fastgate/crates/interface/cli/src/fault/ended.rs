//! What the end of a run or a gate says by itself: a bug that fastgate reports, and a stop at a
//! memory limit that was smaller than it had to be.

use super::{Found, Kind, errors};
use fastgate_base::format::{bytes, duration};
use fastgate_base::widths::{self, Width, Widths};
use fastgate_diag::codes::{cli, queue};
use serde_json::Value;

/// The second try starts on memory that was free all along when it waits no longer than this, which
/// leaves the queue one look to see the first one's memory come back.
const AT_ONCE_MS: u64 = 5_000;

/// The second try has clearly more memory from five quarters on. Less can be a rounding of the
/// same limit.
const MORE: (u64, u64) = (5, 4);

/// The bug that the report's first such error tells.
pub(super) fn internal(doc: &Value) -> Option<Found> {
    let mut codes = errors(doc).filter_map(|error| error["code"].as_str());
    codes.find(|code| is_bug(code)).map(bug)
}

/// A folder that is gone is the one cause of an internal error that is not in fastgate's code.
fn is_bug(code: &str) -> bool {
    code == cli::PANIC.id || (code == cli::INTERNAL.id && std::env::current_dir().is_ok())
}

/// The bug with this `code`. Its own message stays out, because it can name anything.
fn bug(code: &str) -> Found {
    let title = match code == cli::PANIC.id {
        true => format!("fastgate crashed ({code})"),
        false => format!("fastgate hit an internal error ({code})"),
    };
    internal_error(title)
}

/// A bug of a command that kept no report to read its code in.
pub(super) fn bug_of_no_report() -> Found {
    let (crash, internal) = (cli::PANIC.id, cli::INTERNAL.id);
    internal_error(format!(
        "fastgate crashed ({crash}) or hit an internal error ({internal}) and kept no report"
    ))
}

fn internal_error(title: String) -> Found {
    let happened = format!(
        "{title}. What it was asked to check is not known to pass or to fail. The message of the \
         error is left out here, because it can hold private names."
    );
    Found {
        kind: Kind::InternalError,
        title,
        happened,
    }
}

/// A command that was stopped at its memory limit, began again at once with clearly more, and then
/// came to a verdict: the computer had that room, so the first limit was fastgate's own guess. One
/// that began again on fewer threads had all that it may have, which is no fault.
pub(super) fn stopped_with_room(
    doc: &Value,
    command: &str,
    widths: Option<&Widths>,
) -> Option<Found> {
    let again = super::rows(doc, "diagnostics").any(|d| d["code"] == queue::ASKED_ONCE_MORE.id);
    let judged = doc["exit_code"].as_u64().is_some_and(|exit| exit <= 1);
    if !again || !judged {
        return None;
    }
    let widths = widths.filter(|widths| widths.left_out == 0)?;
    let entries = widths.entries.as_slice();
    let starts = entries.iter().enumerate();
    let starts = starts.filter(|(_, width)| width.kind == widths::Kind::Started);
    let starts: Vec<usize> = starts.map(|(place, _)| place).collect();
    let [first, second] = starts[..] else {
        return None;
    };
    let (one, two) = (&entries[first..second], &entries[second]);
    let most = one.iter().map(|width| width.memory_bytes).max()?;
    let asked = one.iter().rfind(|w| w.kind == widths::Kind::Waited);
    let waited_ms = asked.map_or(0, |asked| two.at_ms.saturating_sub(asked.at_ms));
    let more = two.memory_bytes / MORE.0 >= most / MORE.1;
    (most > 0 && more && waited_ms <= AT_ONCE_MS).then(|| room(command, (&one[0], two), waited_ms))
}

fn room(command: &str, (one, two): (&Width, &Width), waited_ms: u64) -> Found {
    let title = format!(
        "A {command} was stopped at fastgate's own memory limit while the computer had room"
    );
    let wait = match waited_ms {
        0 => "at once".to_owned(),
        ms => format!("after a wait of {}", duration(ms)),
    };
    let happened = format!(
        "{title}. It had begun with {}. fastgate began it once more with {} {wait}, so that much \
         was free, and then it came to a verdict. The first try cost {}.",
        bytes(one.memory_bytes),
        bytes(two.memory_bytes),
        duration(two.at_ms.saturating_sub(one.at_ms)),
    );
    Found {
        kind: Kind::StoppedWithRoom,
        title,
        happened,
    }
}
