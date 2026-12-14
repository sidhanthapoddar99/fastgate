//! The theme: its name, a sample of its colours and signs, and how to change it.

use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::theme::{Phase, Role, Scheme};
use crate::widgets::told_in;
use ratatui::text::{Line, Span};

const NAME: u16 = 14;

/// `violet, 1 of 6`.
pub(super) fn value(cx: &Cx<'_>) -> String {
    let scheme = cx.theme.scheme;
    let at = Scheme::ALL.iter().position(|s| *s == scheme).unwrap_or(0);
    format!("{}, {} of {}", scheme.name(), at + 1, Scheme::ALL.len())
}

/// The signs and the bars as this theme draws them.
fn sample(cx: &Cx<'_>) -> Vec<Span<'static>> {
    let t = cx.theme;
    let signs = [(Role::Ok, "✓ "), (Role::Bad, "✗ "), (Role::Warn, "! ")];
    let mut spans: Vec<Span<'static>> = signs.map(|(role, sign)| t.span(role, sign)).into();
    spans.push(t.span(Role::Accent, "▌ "));
    let bar = |phase: Phase| Span::styled(phase.glyph().repeat(3), t.phase(phase));
    spans.extend(Phase::ALL.map(bar));
    spans
}

pub(super) fn cells(cx: &Cx<'_>, columns: usize, room: usize) -> Vec<Line<'static>> {
    let t = cx.theme;
    let head = Line::raw("theme");
    let mut sample = sample(cx);
    let hidden = t.is_plain();
    if columns < 2 {
        let mut spans = vec![Span::raw(format!("{}   ", value(cx)))];
        spans.append(&mut sample);
        let hint = if hidden {
            "NO_COLOR hides its colours"
        } else {
            "Enter takes the next one"
        };
        let mut line = Line::from(spans);
        if line.width() + 3 + hint.len() <= room {
            line.push_span(t.span(Role::Dim, format!("   {hint}")));
        }
        return vec![line];
    }
    if columns < 3 {
        let mut spans = vec![Span::raw(format!("{:<20}", value(cx)))];
        spans.append(&mut sample);
        return vec![head, Line::from(spans)];
    }
    sample.push(t.span(
        Role::Dim,
        match hidden {
            true => "   NO_COLOR hides its colours",
            false => "   Enter takes the next one",
        },
    ));
    vec![head, Line::raw(value(cx)), Line::from(sample)]
}

pub(super) fn detail(cx: &Cx<'_>, room: Room) -> Detail {
    let t = cx.theme;
    let scheme = t.scheme;
    let names = Scheme::ALL.map(Scheme::name).join(", ");
    let next = format!("takes the next one, {}", scheme.next().name());
    let mut enter = format!("{next}. All six: {names}");
    // Half a list of names helps nobody.
    if fmt::cells(&enter) > usize::from(room.width.saturating_sub(NAME)) {
        enter = next;
    }
    if t.is_plain() {
        enter = "the choice is saved, but does not show, because NO_COLOR is set".into();
    }
    let lines = [
        ("Enter", enter.as_str()),
        ("Saved in", "tui.toml in fastgate's home, for every project"),
        ("By command", "fastgate tui theme <name>"),
    ];
    // Each sentence whole where the rows hold them all, else one line each.
    let told = |most: usize| -> Vec<Line<'static>> {
        let each = lines
            .iter()
            .flat_map(|line| told_in(t, *line, (room.width, NAME), most));
        each.collect()
    };
    let mut lines = told(usize::MAX);
    if lines.len() > usize::from(room.rows) {
        lines = told(1);
    }
    lines.truncate(usize::from(room.rows));
    Detail::new(cx, format!("Theme: {}", value(cx)), scheme.blurb(), lines)
}
