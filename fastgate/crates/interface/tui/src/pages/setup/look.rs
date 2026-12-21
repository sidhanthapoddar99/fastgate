//! What setup offers: a row for each choice with its pick, and the theme's own row, with a sample
//! of its colours and signs, until the choices are read.

use crate::cx::{Cx, Offered};
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::setup::Choice;
use crate::theme::{Phase, Role, Scheme};
use crate::widgets::told_in;
use ratatui::text::{Line, Span};

const NAME: u16 = 14;

/// `violet, 1 of 9`.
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
    let bar = |phase: Phase| Span::styled(t.fill(phase).repeat(3), t.phase(phase));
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
    Detail::titled(cx, format!("Theme: {}", value(cx)), scheme.blurb(), lines)
}

/// `✓ recommended` in the good colour beside the pick fastgate recommends, else the one it
/// recommends, dim.
pub(super) fn recommends(cx: &Cx<'_>, choice: &Choice) -> Span<'static> {
    let t = cx.theme;
    match choice.picked == choice.recommended {
        true => t.span(Role::Ok, "✓ recommended"),
        false => t.span(Role::Dim, choice.options[choice.recommended].label.clone()),
    }
}

/// What a choice's row says beside the list, where a page shows it.
pub(super) fn choice_detail(cx: &Cx<'_>, choice: &Choice, room: Room) -> Detail {
    let t = cx.theme;
    let lines = [
        ("Picked", choice.picked_label()),
        ("Enter", "shows every option, with what each does here"),
    ];
    let lines = lines
        .iter()
        .flat_map(|l| told_in(t, *l, (room.width, NAME), 2))
        .collect();
    Detail::titled(cx, choice.title.clone(), String::new(), lines)
}

/// Why setup's choices are not listed: still being read, or why they could not be.
fn offer_words(cx: &Cx<'_>) -> (Role, String) {
    match cx.offered {
        Offered::Failed(why) => (
            Role::Warn,
            format!("! Setup's choices could not be read: {why}"),
        ),
        Offered::Read(_) => (Role::Dim, "Setup offers no choice on this machine.".into()),
        Offered::NotAsked | Offered::Reading => (Role::Dim, "Reading what setup offers…".into()),
    }
}

pub(super) fn offer_cells(cx: &Cx<'_>, columns: usize) -> Vec<Line<'static>> {
    let (role, words) = offer_words(cx);
    let mut cells = vec![Line::default(); columns.saturating_sub(1)];
    cells.push(Line::from(cx.theme.span(role, words)));
    cells
}

pub(super) fn offer_detail(cx: &Cx<'_>, room: Room) -> Detail {
    let (_, words) = offer_words(cx);
    let lines = told_in(cx.theme, ("Why", &words), (room.width, NAME), usize::MAX);
    Detail::titled(cx, "Setup's choices".to_owned(), String::new(), lines)
}
