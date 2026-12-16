//! A setting's editor in its box, as the settings of other tools show one: the options first,
//! one per line with what each means, which one is in force and which is the default; then a
//! rule, and under it what explains them. Each row of the editor carries its index, so a click
//! lands on what is drawn.

use crate::app::mode::edit::{self, Draft, Editor, Row};
use crate::catalogue::{Kind, readable};
use crate::pages::Room;
use crate::theme::{Role, Theme};
use crate::widgets::popup::{Popup, rule};
use crate::widgets::wrapped;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// The mark of the value in force, in its own column at the right of an option.
const CURRENT: &str = "✓ current";
/// The column after it, as wide as setup's `recommended`, so the columns line up.
const TAG: usize = 11;

/// Lines and the editor row each one shows.
#[derive(Default)]
pub(super) struct Lines {
    lines: Vec<Line<'static>>,
    tags: Vec<Option<usize>>,
}

impl Lines {
    pub(super) fn put(&mut self, line: Line<'static>, tag: Option<usize>) {
        self.lines.push(line);
        self.tags.push(tag);
    }

    pub(super) fn words(&mut self, t: &Theme, role: Role, text: &str, width: u16) {
        for line in wrapped(t, role, text, width) {
            self.put(line, None);
        }
    }

    pub(super) fn blank(&mut self) {
        self.put(Line::default(), None);
    }
}

pub(crate) fn popup(
    t: &Theme,
    editor: &Editor,
    short: &dyn Fn(&str) -> String,
    room: Room,
) -> Popup {
    let mut out = Lines::default();
    if editor.edits() {
        rows(t, editor, room.width, &mut out);
        out.put(rule(t, room.width), None);
    }
    super::explain::explain(t, editor, short, room.width, &mut out);
    let (lines, tags) = scrolled(out, editor, usize::from(room.rows));
    Popup {
        title: title(t, editor),
        lines,
        tags,
        keys: super::setting::keys(t, &said_keys(editor)),
    }
}

/// `<Group> · <Setting>`, then the file a save writes, or that it is shown only.
fn title(t: &Theme, editor: &Editor) -> Line<'static> {
    let entry = &editor.entry;
    let name = entry.key.rsplit('.').next().unwrap_or(&entry.key);
    let place = editor
        .layer
        .as_ref()
        .map_or("in force".to_owned(), |(l, _)| format!("{} file", l.name()));
    Line::from(vec![
        t.span(Role::Dim, format!("{} · ", entry.group)),
        Span::styled(name.to_owned(), t.bold()),
        t.span(Role::Dim, format!("  {place}")),
    ])
}

/// The editor's rows. Options say themselves; a field or a list has a head that names the file.
fn rows(t: &Theme, editor: &Editor, width: u16, out: &mut Lines) {
    if !matches!(editor.draft, Draft::Pick { .. }) {
        let layer = editor.layer.as_ref().map_or("", |(l, _)| l.name());
        let head = format!("New value for the {layer} file");
        out.put(Line::from(Span::styled(head, t.bold())), None);
    }
    for (at, row) in editor.rows().into_iter().enumerate() {
        let selected = at == editor.at;
        let mut spans = vec![t.span(Role::Accent, if selected { " › " } else { "   " })];
        spans.extend(row_spans(t, editor, row, selected, width));
        let mut line = Line::from(spans);
        if selected {
            line = line.style(t.selected());
        }
        out.put(line, Some(at));
    }
    let problem = editor.problem();
    if let Some(problem) = &problem {
        out.words(t, Role::Bad, problem, width);
    }
    if problem.is_none()
        && let Kind::Text {
            example: Some(example),
            ..
        } = &editor.entry.kind
        && matches!(editor.draft, Draft::Text { .. })
    {
        out.words(t, Role::Dim, &format!("For example: {example}"), width);
    }
}

fn row_spans(
    t: &Theme,
    editor: &Editor,
    row: Row,
    selected: bool,
    width: u16,
) -> Vec<Span<'static>> {
    match (row, &editor.draft) {
        (Row::Option(n), Draft::Pick { .. }) => option(t, editor, n, width),
        (Row::Field, Draft::Text { text, cursor }) => {
            let room = usize::from(width).saturating_sub(6).min(48);
            field(t, text, editor.typing.then_some(*cursor), room)
        }
        (Row::Item(n), Draft::List { items, cursor }) => {
            let typing = editor.typing && selected;
            let room = usize::from(width).saturating_sub(6);
            let mut spans = vec![t.span(Role::Dim, "• ")];
            spans.extend(text_spans(t, &items[n], typing.then_some(*cursor), room));
            spans
        }
        (Row::Add, _) => vec![t.span(Role::Dim, "+ add an item")],
        (Row::Remove, _) => remove(t, editor),
        _ => Vec::new(),
    }
}

/// One option: its mark and label, what it means cut to fit, then in their own columns at the
/// right `✓ current` on the value in force and `default` on fastgate's default.
fn option(t: &Theme, editor: &Editor, n: usize, width: u16) -> Vec<Span<'static>> {
    let Draft::Pick { options, picked } = &editor.draft else {
        return Vec::new();
    };
    let option = &options[n];
    let style = match n == *picked {
        true => t.style(Role::Accent).add_modifier(Modifier::BOLD),
        false => t.style(Role::Text),
    };
    let label = options.iter().map(|o| o.label.chars().count()).max();
    let label = label.unwrap_or(0).max(6);
    let value = edit::said(&option.value);
    let entry = &editor.entry;
    let current = entry
        .in_force()
        .is_some_and(|h| edit::plain(&h.value) == value);
    let default = entry
        .default
        .as_deref()
        .is_some_and(|d| edit::plain(d) == value);
    // ` › ` before, `● `, the label and two spaces, then the two columns at the right.
    let says = usize::from(width)
        .saturating_sub(3 + 2 + label + 2 + CURRENT.chars().count() + 2 + TAG + 2);
    let says = format!("{:says$}  ", crate::fmt::fit(&option.says, says));
    let marks = format!(
        "{:w$}  ",
        if current { CURRENT } else { "" },
        w = CURRENT.chars().count()
    );
    vec![
        Span::styled(if n == *picked { "● " } else { "○ " }, style),
        Span::styled(format!("{:label$}  ", option.label), style),
        t.span(Role::Dim, says),
        t.span(Role::Ok, marks),
        t.span(
            Role::Dim,
            format!("{:TAG$}", if default { "default" } else { "" }),
        ),
    ]
}

/// A text field in brackets, the cursor shown while it has the keys.
fn field(t: &Theme, text: &str, cursor: Option<usize>, room: usize) -> Vec<Span<'static>> {
    let mut spans = vec![t.span(Role::Dim, "[ ")];
    spans.extend(text_spans(t, text, cursor, room));
    let used = text.chars().count() + usize::from(cursor.is_some());
    spans.push(Span::raw(" ".repeat(room.saturating_sub(used))));
    spans.push(t.span(Role::Dim, " ]"));
    spans
}

/// The text, the cell under the cursor drawn reversed; the end of a long text stays in view.
fn text_spans(t: &Theme, text: &str, cursor: Option<usize>, room: usize) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let at = cursor.unwrap_or(chars.len()).min(chars.len());
    let first = (at + 1).saturating_sub(room.max(1));
    let shown: String = chars[first..at].iter().collect();
    let mut spans = vec![t.span(Role::Text, shown)];
    let Some(_) = cursor else {
        let rest: String = chars[at..].iter().take(room).collect();
        spans.push(t.span(Role::Text, rest));
        return spans;
    };
    let under = chars.get(at).map_or(" ".to_owned(), char::to_string);
    let reversed = t.style(Role::Text).add_modifier(Modifier::REVERSED);
    spans.push(Span::styled(under, reversed));
    let rest: String = chars
        .iter()
        .skip(at + 1)
        .take(room.saturating_sub(at - first + 1))
        .collect();
    spans.push(t.span(Role::Text, rest));
    spans
}

/// "Remove from this file", with what is in force after.
fn remove(t: &Theme, editor: &Editor) -> Vec<Span<'static>> {
    let then = match editor.after_remove() {
        Some(held) => format!(
            "  then {} from {}",
            readable(&editor.entry.key, &held.value),
            edit::place(&held.from)
        ),
        None => "  then nothing sets it".to_owned(),
    };
    vec![
        t.span(Role::Bad, "✕ Remove from this file"),
        t.span(Role::Dim, then),
    ]
}

/// The `room` lines that keep the selected row in view, from the top where they fit, and the
/// last lines, which say what saving does, where there is room.
fn scrolled(out: Lines, editor: &Editor, room: usize) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
    let at = out.tags.iter().position(|t| *t == Some(editor.at));
    let top = match at {
        Some(at) if at >= room => at + 1 - room,
        _ => 0,
    };
    let lines = out.lines.into_iter().skip(top).take(room).collect();
    (lines, out.tags.into_iter().skip(top).take(room).collect())
}

/// The keys the pop-up's last line names, for what has the keys now.
fn said_keys(editor: &Editor) -> Vec<&'static str> {
    let row = editor.row();
    match (&editor.draft, editor.typing) {
        _ if !editor.edits() => vec!["Esc close"],
        (Draft::Text { .. }, true) => vec!["Enter save", "←→ cursor", "Esc stop typing"],
        (Draft::List { .. }, true) => vec!["Enter done", "←→ cursor", "Esc stop typing"],
        (Draft::List { .. }, false) if matches!(row, Some(Row::Item(_))) => {
            vec![
                "↑↓ select",
                "Enter edit",
                "a add",
                "d delete",
                "s save",
                "Esc close",
            ]
        }
        (Draft::List { .. }, false) => vec!["↑↓ select", "Enter do", "s save", "Esc close"],
        (Draft::Text { .. }, false) => vec!["↑↓ select", "Enter edit", "s save", "Esc close"],
        _ => vec!["↑↓ pick", "Enter save", "Esc close"],
    }
}
