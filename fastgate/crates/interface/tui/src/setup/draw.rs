//! Draws the form into a buffer: a head with the keys, each choice with its options and what it
//! does, and what saving would write. When it is taller than the screen, it scrolls so the choice
//! with the keys shows whole.

use super::form::{Choice, Form};
use crate::theme::{Role, Theme};
use ratatui::buffer::Buffer;
#[cfg(test)]
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

const INDENT: &str = "    ";

pub(super) fn draw(form: &Form, plan: &[String], theme: &Theme, buffer: &mut Buffer) {
    let area = buffer.area;
    buffer.set_style(area, theme.base());
    let width = usize::from(area.width.max(20));
    let (lines, at) = lines(form, plan, theme, width);
    let height = usize::from(area.height);
    let top = at
        .map(|(start, end)| end.saturating_sub(height).min(start))
        .unwrap_or(0);
    for (row, line) in lines.iter().skip(top).take(height).enumerate() {
        let y = area.y + u16::try_from(row).unwrap_or(u16::MAX);
        buffer.set_line(area.x, y, line, area.width);
    }
}

/// Every line, and the first and the last line after the choice with the keys.
fn lines(
    form: &Form,
    plan: &[String],
    theme: &Theme,
    width: usize,
) -> (Vec<Line<'static>>, Option<(usize, usize)>) {
    let mut out = vec![
        Line::from(Span::styled(
            " fastgate setup",
            theme.style(Role::Accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            " ↑ ↓ choose   ← → or space change   r recommended   Enter save   Esc leave",
            theme.style(Role::Dim),
        )),
        Line::default(),
    ];
    let mut at = None;
    for (index, choice) in form.choices.iter().enumerate() {
        let start = out.len();
        out.extend(choice_lines(choice, index == form.at(), theme, width));
        out.push(Line::default());
        if index == form.at() {
            at = Some((start, out.len()));
        }
    }
    out.push(Line::from(Span::styled(" Saving writes", theme.bold())));
    for line in plan {
        for part in wrap(line, width.saturating_sub(INDENT.len())) {
            out.push(Line::from(Span::styled(
                format!("{INDENT}{part}"),
                theme.style(Role::Dim),
            )));
        }
    }
    (out, at)
}

fn choice_lines(
    choice: &Choice,
    has_keys: bool,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let (mark, title) = if has_keys {
        (theme.style(Role::Accent), theme.bold())
    } else {
        (theme.style(Role::Dim), theme.style(Role::Text))
    };
    let mut head = Line::from(vec![
        Span::styled(if has_keys { " › " } else { "   " }, mark),
        Span::styled(choice.title.clone(), title),
    ]);
    if has_keys {
        head = head.patch_style(theme.selected());
    }
    let mut out = vec![head];
    out.extend(options(choice, theme, width));
    for part in wrap(&choice.helps, width.saturating_sub(INDENT.len())) {
        out.push(Line::from(Span::styled(
            format!("{INDENT}{part}"),
            theme.style(Role::Dim),
        )));
    }
    out
}

/// The options on as many lines as they need: the picked one marked and in the accent, the
/// recommended one followed by a dim word, so neither rests on colour alone.
fn options(choice: &Choice, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut spans: Vec<Span<'static>> = vec![Span::raw(INDENT)];
    let mut used = INDENT.len();
    for (index, label) in choice.options.iter().enumerate() {
        let picked = index == choice.picked;
        let mut parts = vec![Span::styled(
            format!("{} {label}", if picked { "●" } else { "○" }),
            if picked {
                theme.style(Role::Accent).add_modifier(Modifier::BOLD)
            } else {
                theme.style(Role::Text)
            },
        )];
        if index == choice.recommended {
            parts.push(Span::styled(" (recommended)", theme.style(Role::Dim)));
        }
        parts.push(Span::raw("   "));
        let size: usize = parts.iter().map(|s| s.content.chars().count()).sum();
        if used + size > width && used > INDENT.len() {
            out.push(Line::from(std::mem::replace(
                &mut spans,
                vec![Span::raw(INDENT)],
            )));
            used = INDENT.len();
        }
        used += size;
        spans.extend(parts);
    }
    out.push(Line::from(spans));
    out
}

/// `text` in lines of at most `width` characters, broken between words. A word longer than a line
/// stands alone on its line.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let needed = line.chars().count() + usize::from(!line.is_empty()) + word.chars().count();
        if !line.is_empty() && needed > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

/// The form as plain text at `width` columns, one line each.
#[cfg(test)]
pub(super) fn text(form: &Form, plan: &[String], theme: &Theme, width: u16, height: u16) -> String {
    let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
    draw(form, plan, theme, &mut buffer);
    (0..height)
        .map(|y| {
            let row: String = (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect();
            row.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
