//! The four activities with their colours, as the heading of a table explains the bars over it
//! or in it.

use crate::theme::{Activity, Role, Theme};
use ratatui::text::{Line, Span};

/// `▆ Build`.
pub(crate) fn entry(t: &Theme, activity: Activity) -> Vec<Span<'static>> {
    vec![
        t.swatch(activity),
        t.span(Role::Dim, format!(" {}", activity.word())),
    ]
}

/// All four in one line of at most `cells`, close together where two spaces between them do not
/// fit. `None` where even that does not.
pub(crate) fn line(t: &Theme, cells: u16) -> Option<Line<'static>> {
    let apart = |gap: &'static str| {
        let mut line = Line::default();
        for activity in Activity::ALL {
            if !line.spans.is_empty() {
                line.push_span(gap);
            }
            line.extend(entry(t, activity));
        }
        line
    };
    let mut lines = ["  ", " "].into_iter().map(apart);
    lines.find(|line| line.width() <= usize::from(cells))
}
