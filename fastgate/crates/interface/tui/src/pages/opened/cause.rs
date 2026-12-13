//! A cause whose run is no longer listed: what it says, the tests that met it, and since when.

use super::{fault, top};
use crate::app::opened::Opened;
use crate::cx::Cx;
use crate::fmt;
use crate::say;
use crate::theme::Role;
use crate::widgets::{cut, label};
use fastgate_status::FailureCause;
use ratatui::text::{Line, Span};

const NAME: u16 = 15;

/// The lines above the log, the most telling first.
pub(super) fn lines(
    cx: &Cx<'_>,
    opened: &Opened,
    cause: &FailureCause,
    width: u16,
) -> Vec<Line<'static>> {
    let failures = opened.failures();
    let Some(failure) = failures.first() else {
        return Vec::new();
    };
    let broke = match cause.case_count {
        0 => format!("{} {}", cause.target, fault::ended(failure)),
        n => format!("{} failed", fmt::count(n.into(), "test", "tests")),
    };
    let mut lines = top::of_failure(cx, &broke, failure, cause.case_count < 2, width);
    let said = |name: &str, text: String| {
        let text = vec![Span::styled(text, cx.theme.style(Role::Text))];
        let mut line = Line::raw("  ");
        line.extend(label(cx.theme, name, NAME, text).spans);
        cut(line, width)
    };
    lines.push(said("Met", met(cx, cause)));
    if cause.cases.len() > 1 {
        lines.push(said("Tests", cause.cases.join(", ")));
    }
    for place in &cause.places {
        let name = cx.facts.names.worktree(&place.worktree);
        lines.push(said(&name, say::cause::stood(&cx.facts.time, place)));
    }
    lines
}

fn met(cx: &Cx<'_>, cause: &FailureCause) -> String {
    let when = |ms| say::moment(&cx.facts.time, ms);
    let at = cause.first_commit.as_deref();
    let at = at.map_or_else(String::new, |commit| {
        format!(" at commit {}", say::commit(commit))
    });
    match cause.commands {
        1 => format!("once, {}{at}", when(cause.first_ms)),
        n => format!(
            "in {} runs, first {}{at}, last {}",
            fmt::number(n.into()),
            when(cause.first_ms),
            when(cause.last_ms)
        ),
    }
}
