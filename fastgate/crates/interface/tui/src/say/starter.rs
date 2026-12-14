//! Who started a run, in a column and in a sentence.

use crate::fmt;
use crate::theme::{Role, Theme};
use fastgate_base::starter::Starter;
use ratatui::text::Line;

/// The cells of the column. Every short name of an agent that this build knows fits.
pub(crate) const CELLS: u16 = 10;

/// The short name in the column. The detail has the whole one.
pub(crate) fn cell(t: &Theme, by: &Starter) -> Line<'static> {
    if *by == Starter::Unknown {
        return Line::from(t.span(Role::Dim, fmt::UNKNOWN));
    }
    let name = by.label();
    let short = match name {
        "Antigravity" => "Agy",
        "GitHub Copilot" => "Copilot",
        "Factory Droid" => "Droid",
        _ => name.split(' ').next().unwrap_or(name),
    };
    let dot = match by {
        Starter::Agent { .. } => Some(t.agent(name).unwrap_or_else(|| t.project(name))),
        _ => None,
    };
    crate::widgets::dotted(dot, fmt::fit(short, usize::from(CELLS) - 2))
}

/// `by Claude Code`. `None` when nobody knows.
pub(crate) fn by(by: &Starter) -> Option<String> {
    match by {
        Starter::Unknown => None,
        Starter::Script => Some("by a script".into()),
        by => Some(format!("by {}", by.label())),
    }
}
