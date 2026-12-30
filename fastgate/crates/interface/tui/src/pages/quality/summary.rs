//! The sizes and the limits of the history above both lists.

use super::TOP;
use super::rows::{growth, path};
use crate::cx::Cx;
use crate::fmt;
use crate::model::look::Days;
use crate::pages::Detail;
use crate::theme::Role;
use fastgate_quality::{Amount, Code};
use ratatui::text::{Line, Span};

pub(super) fn make(cx: &Cx<'_>, code: &Code) -> Detail {
    let title = match cx.scope.code_days {
        Days::Today => "Lines now and change today",
        _ => "Lines now and change in the last 7 days",
    };
    let count = fmt::count(code.commits as u64, "commit", "commits");
    let mut lines = warnings(cx, code, cx.wide);
    let mut source = total(cx, "Code", &code.code);
    let tests = total(cx, "Tests", &code.tests);
    if source.width() + 4 + tests.width() <= usize::from(cx.wide) {
        source.push_span(Span::raw("    "));
        source.extend(tests.spans);
        lines.push(source);
    } else {
        lines.extend([source, tests]);
    }
    if cx.scope.code_tab == super::Tab::HardPlaces && !code.places.is_empty() {
        lines.push(Line::raw(share(code)));
    }
    Detail::titled(cx, title, count, lines)
}

fn total(cx: &Cx<'_>, name: &'static str, amount: &Amount) -> Line<'static> {
    let size = fmt::count(amount.lines, "line", "lines");
    Line::from(vec![
        Span::styled(name, cx.theme.bold()),
        Span::raw(format!("  {size}  ")),
        cx.theme.span(Role::Measure, growth(amount.last_week())),
    ])
}

fn share(code: &Code) -> String {
    let n = code.places.len().min(TOP);
    let files = match n {
        1 => "One file holds".to_owned(),
        10 => "Ten files hold".to_owned(),
        n => format!("{n} files hold"),
    };
    let held = code.held(TOP);
    format!(
        "{files} {:.1}% of the code and took {:.1}% of its changes.",
        held.lines * 100.0,
        held.changes * 100.0
    )
}

fn warnings(cx: &Cx<'_>, code: &Code, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(first) = code.unread.first() {
        let more = match code.unread.len() - 1 {
            0 => String::new(),
            n => format!(" and {n} more (? lists them)"),
        };
        let label = "Could not read ";
        let taken = u16::try_from(label.len() + more.len()).unwrap_or(width);
        let first = path(first, width.saturating_sub(taken));
        lines.push(Line::raw(format!("{label}{first}{more}")));
    }
    if let Some(start) = code.history_since_ms {
        let time = &cx.facts.time;
        let since = time.date(start).unwrap_or_else(|| time.ago(start));
        lines.push(Line::raw(format!("Shallow clone. History starts {since}.")));
    }
    if code.commits < 10 {
        lines.push(Line::raw("Fewer than 10 commits. Try a longer period."));
    }
    lines
}
