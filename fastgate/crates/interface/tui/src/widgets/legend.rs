//! The four activities with their colours, as the heading of a table explains the bars over it.

use crate::theme::{Activity, Role, Theme};
use ratatui::text::Span;

/// `▆ Build`.
pub(crate) fn entry(t: &Theme, activity: Activity) -> Vec<Span<'static>> {
    vec![
        t.swatch(activity),
        t.span(Role::Dim, format!(" {}", activity.word())),
    ]
}
