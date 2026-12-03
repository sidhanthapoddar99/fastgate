//! Present bounded, advisory project analytics in the existing output modes.

use fastgate_status::insights::{Insight, Snapshot};
use std::fmt::Write;

const TEXT_LIMIT: usize = 3;

pub(crate) fn text(snapshot: &Snapshot) -> String {
    let mut text = String::new();
    for insight in snapshot.new_or_worse.iter().take(TEXT_LIMIT) {
        let message = crate::runview::verdict::single_line(&insight.message);
        let _ = writeln!(text, "  {}: {message}", insight.code);
    }
    if text.is_empty() {
        return text;
    }
    format!("Performance insights\n{text}")
}

pub(crate) fn suggestions(snapshot: &Snapshot) -> Option<&[Insight]> {
    (!snapshot.suggestions.is_empty()).then_some(&snapshot.suggestions)
}
