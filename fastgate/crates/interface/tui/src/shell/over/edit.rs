//! A setting's editor as a pop-up: what the setting does, every place that sets it with the one in
//! force first, then the value being made for this layer's file, and what saving will do. Each
//! row of the editor carries its index, so a click lands on what is drawn.

use crate::app::mode::edit::{self, Draft, Editor, Row};
use crate::catalogue::{Held, Kind, readable};
use crate::pages::Room;
use crate::theme::{Role, Theme};
use crate::widgets::popup::Popup;
use crate::widgets::wrapped;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// The cells a value takes in the list of places before its source.
const VALUE: usize = 24;

/// Lines and the editor row each one shows.
#[derive(Default)]
struct Lines {
    lines: Vec<Line<'static>>,
    tags: Vec<Option<usize>>,
}

impl Lines {
    fn put(&mut self, line: Line<'static>, tag: Option<usize>) {
        self.lines.push(line);
        self.tags.push(tag);
    }

    fn words(&mut self, t: &Theme, role: Role, text: &str, width: u16) {
        for line in wrapped(t, role, text, width) {
            self.put(line, None);
        }
    }

    fn blank(&mut self) {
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
    out.words(t, Role::Text, &editor.entry.about, room.width);
    out.blank();
    places(t, editor, short, &mut out);
    if let Some(note) = &editor.entry.note {
        out.words(t, Role::Warn, note, room.width);
    }
    out.blank();
    if let Some(why) = &editor.why {
        out.words(t, Role::Dim, why, room.width);
    }
    if editor.edits() {
        rows(t, editor, room.width, &mut out);
        out.blank();
        after(t, editor, short, room.width, &mut out);
    }
    let (lines, tags) = scrolled(out, editor, usize::from(room.rows));
    Popup {
        title: title(t, editor),
        lines,
        tags,
        keys: super::setting::keys(t, &said_keys(editor)),
    }
}

fn title(t: &Theme, editor: &Editor) -> Line<'static> {
    let place = editor
        .layer
        .as_ref()
        .map_or("in force".to_owned(), |(l, _)| format!("{} file", l.name()));
    Line::from(vec![
        Span::styled(editor.entry.key.clone(), t.bold()),
        t.span(Role::Dim, format!("  {place}")),
    ])
}

/// Each place that sets it, the one in force marked, then the default.
fn places(t: &Theme, editor: &Editor, short: &dyn Fn(&str) -> String, out: &mut Lines) {
    out.put(Line::from(Span::styled("Where it is set", t.bold())), None);
    let entry = &editor.entry;
    for (at, held) in entry.set.iter().enumerate() {
        out.put(place(t, &entry.key, held, at == 0, short), None);
    }
    let default = entry
        .default
        .as_deref()
        .map_or("unset".to_owned(), |d| readable(&entry.key, d));
    let line = Line::from(vec![
        mark(t, entry.set.is_empty()),
        t.span(
            Role::Dim,
            format!("{:VALUE$}  ", crate::fmt::fit(&default, VALUE)),
        ),
        t.span(Role::Dim, "the default"),
    ]);
    out.put(line, None);
}

fn place(
    t: &Theme,
    key: &str,
    held: &Held,
    wins: bool,
    short: &dyn Fn(&str) -> String,
) -> Line<'static> {
    let value = crate::fmt::fit(&readable(key, &held.value), VALUE);
    let role = if wins { Role::Text } else { Role::Dim };
    // A file's name says which place it is, so it stands alone; a default, a variable or a
    // flag has no file and is said in words.
    let place = match held.file.is_empty() {
        true => edit::place(&held.from),
        false => short(&held.file),
    };
    Line::from(vec![
        mark(t, wins),
        t.span(role, format!("{value:VALUE$}  ")),
        t.span(role, place),
    ])
}

/// `●` beside the value in force.
fn mark(t: &Theme, wins: bool) -> Span<'static> {
    match wins {
        true => t.span(Role::Accent, "  ● "),
        false => Span::raw("    "),
    }
}

/// The editor's rows under a head that names the file.
fn rows(t: &Theme, editor: &Editor, width: u16, out: &mut Lines) {
    let layer = editor.layer.as_ref().map_or("", |(l, _)| l.name());
    let head = format!("New value for the {layer} file");
    out.put(Line::from(Span::styled(head, t.bold())), None);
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
        (Row::Option(n), Draft::Pick { options, picked }) => {
            let option = &options[n];
            let style = match n == *picked {
                true => t.style(Role::Accent).add_modifier(Modifier::BOLD),
                false => t.style(Role::Text),
            };
            let label = options.iter().map(|o| o.label.chars().count()).max();
            let label = label.unwrap_or(0).max(6);
            vec![
                Span::styled(if n == *picked { "● " } else { "○ " }, style),
                Span::styled(format!("{:label$}  ", option.label), style),
                t.span(Role::Dim, option.says.clone()),
            ]
        }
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

/// The file saving writes, what stands above it, and why the last save was refused.
fn after(t: &Theme, editor: &Editor, short: &dyn Fn(&str) -> String, width: u16, out: &mut Lines) {
    if let Some(file) = editor.saves_in() {
        out.words(t, Role::Dim, &format!("Saves in {}", short(&file)), width);
    }
    if let Some(above) = editor.above() {
        let words = format!(
            "{} from {} stands above this file, so a change here does not show until that is \
             unset.",
            readable(&editor.entry.key, &above.value),
            edit::place(&above.from)
        );
        out.words(t, Role::Warn, &words, width);
    }
    if editor.sent.is_some() {
        out.words(t, Role::Dim, "Saving…", width);
    }
    if let Some(refused) = &editor.refused {
        out.words(t, Role::Bad, &format!("Not saved: {refused}"), width);
    }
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
