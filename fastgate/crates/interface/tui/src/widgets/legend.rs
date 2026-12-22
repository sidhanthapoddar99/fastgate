//! The four activities with their colours, the same words in the heading of a table and under
//! the bars that it explains.

use crate::theme::{Activity, Role, Theme};
use ratatui::text::{Line, Span};

/// `▆ Build`.
pub(crate) fn entry(t: &Theme, activity: Activity) -> Vec<Span<'static>> {
    vec![
        t.swatch(activity),
        t.span(Role::Dim, format!(" {}", activity.word())),
    ]
}

/// The entries of the activities that `shown` holds, in the order of a table's columns.
pub(crate) fn line(t: &Theme, shown: &[Activity]) -> Line<'static> {
    let mut line = Line::default();
    for activity in Activity::ALL.into_iter().filter(|a| shown.contains(a)) {
        if !line.spans.is_empty() {
            line.push_span(Span::raw("   "));
        }
        line.extend(entry(t, activity));
    }
    line
}
