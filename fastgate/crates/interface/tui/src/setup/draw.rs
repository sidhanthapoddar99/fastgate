//! Draws the form into a buffer. Every page has the same frame: a head with where the person is,
//! the row of steps, the page itself, and the keys at the foot.

pub(crate) mod body;
mod sketch;

use super::form::{Form, Move, Page};
use crate::theme::{Role, Theme};
use ratatui::buffer::Buffer;
#[cfg(test)]
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::ops::Range;

/// The left margin of everything under the head.
const MARGIN: &str = "  ";

/// A place on the screen that a click asks a move of.
pub(super) struct Hit {
    pub(super) row: u16,
    pub(super) columns: Range<u16>,
    pub(super) asks: Move,
}

/// Draws the form, and says where a click asks for what.
pub(super) fn draw(form: &Form, plan: &[String], theme: &Theme, buffer: &mut Buffer) -> Vec<Hit> {
    let area = buffer.area;
    buffer.set_style(area, theme.base());
    let width = usize::from(area.width.max(20));
    let height = usize::from(area.height);
    let (steps, named) = steps(form, theme, width);
    let mut top = vec![head(form, theme, width), steps];
    top.push(Line::default());
    let foot = [rule(theme, width), keys(form, theme)];
    let room = height.saturating_sub(top.len() + foot.len());
    let body_at = top.len();
    let (body, options) = body::lines(form, plan, theme, width, room);
    top.extend(body);
    let at = |row: usize| area.y + u16::try_from(row).unwrap_or(u16::MAX);
    let column = |x: usize| area.x + u16::try_from(x).unwrap_or(u16::MAX);
    let mut hits: Vec<Hit> = named
        .into_iter()
        .map(|(columns, page)| Hit {
            row: at(1),
            columns: column(columns.start)..column(columns.end),
            asks: Move::Go(page),
        })
        .collect();
    hits.extend(options.into_iter().enumerate().filter_map(|(row, option)| {
        Some(Hit {
            row: at(body_at + row),
            columns: area.x..area.x + area.width,
            asks: Move::Pick(option?),
        })
    }));
    for (row, line) in top.iter().enumerate().take(height) {
        buffer.set_line(area.x, at(row), line, area.width);
    }
    if height >= top.len() + foot.len() {
        for (row, line) in foot.iter().enumerate() {
            buffer.set_line(area.x, at(height - foot.len() + row), line, area.width);
        }
    }
    hits
}

/// `fastgate setup` on the left, where the person is on the right.
fn head(form: &Form, theme: &Theme, width: usize) -> Line<'static> {
    let title = " fastgate setup";
    let place = match form.page() {
        Page::Welcome => "Welcome".to_owned(),
        Page::Choice(at) => format!("Step {} of {}", at + 1, form.choices.len()),
        Page::Review => "Review".to_owned(),
        Page::Done => "Done".to_owned(),
    };
    let gap = width.saturating_sub(title.chars().count() + place.chars().count() + 1);
    Line::from(vec![
        Span::styled(
            title,
            theme.style(Role::Accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(gap.max(1))),
        Span::styled(place, theme.style(Role::Dim)),
    ])
}

/// Every page by name, the done ones ticked and the open one marked, or a dot for each where
/// the names do not fit; and the columns of each page's name or dot.
fn steps(form: &Form, theme: &Theme, width: usize) -> (Line<'static>, Vec<(Range<usize>, Page)>) {
    let pages = form.pages();
    let open = pages.iter().position(|p| *p == form.page()).unwrap_or(0);
    let name = |page: &Page| match page {
        Page::Welcome => "Welcome".to_owned(),
        Page::Choice(at) => form.choices[*at].short.clone(),
        Page::Review => "Review".to_owned(),
        Page::Done => "Done".to_owned(),
    };
    let style = |index: usize| match index.cmp(&open) {
        std::cmp::Ordering::Less => theme.style(Role::Ok),
        std::cmp::Ordering::Equal => theme.selected().add_modifier(Modifier::BOLD),
        std::cmp::Ordering::Greater => theme.style(Role::Dim),
    };
    let named: Vec<String> = pages
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let sign = if index < open { "✓ " } else { "" };
            format!(" {sign}{} ", name(page))
        })
        .collect();
    let wide: usize = named.iter().map(|n| n.chars().count() + 1).sum::<usize>() + 1;
    let mut spans = vec![Span::raw(" ")];
    let mut places = Vec::new();
    let mut x = 1;
    for (index, text) in named.into_iter().enumerate() {
        let shown = if wide > width {
            let dot = if index == open { "●" } else { "○" };
            format!("{dot} ")
        } else {
            if index > 0 {
                spans.push(Span::styled("›", theme.style(Role::Dim)));
                x += 1;
            }
            text
        };
        let end = x + shown.chars().count();
        places.push((x..end, pages[index]));
        x = end;
        spans.push(Span::styled(shown, style(index)));
    }
    (Line::from(spans), places)
}

fn rule(theme: &Theme, width: usize) -> Line<'static> {
    Line::from(Span::styled(
        "─".repeat(width),
        Style::default().fg(theme.faint()),
    ))
}

/// The keys this page takes.
fn keys(form: &Form, theme: &Theme) -> Line<'static> {
    let keys: &[(&str, &str)] = match form.page() {
        Page::Welcome => &[("Enter", "start"), ("Esc", "keep the recommended settings")],
        Page::Choice(_) if form.in_row() => &[
            ("↑ ↓", "pick"),
            ("← →", "change"),
            ("PgUp PgDn", "faster"),
            ("Enter", "next"),
            ("Backspace", "back"),
            ("r", "recommended"),
            ("Esc", "leave"),
        ],
        Page::Choice(_) => &[
            ("↑ ↓", "pick"),
            ("Enter", "next"),
            ("←", "back"),
            ("r", "recommended"),
            ("Esc", "leave"),
        ],
        Page::Review => &[
            ("Enter", "save"),
            ("←", "back"),
            ("r", "all recommended"),
            ("Esc", "leave without saving"),
        ],
        Page::Done => &[("Enter", "open the live view"), ("Esc", "finish")],
    };
    let mut spans = vec![Span::raw(" ")];
    for (key, does) in keys {
        spans.push(Span::styled(*key, theme.bold()));
        spans.push(Span::styled(format!(" {does}    "), theme.style(Role::Dim)));
    }
    if form.page() != Page::Done {
        spans.push(Span::styled(
            "WASD and the mouse work too",
            theme.style(Role::Dim),
        ));
    }
    Line::from(spans)
}

/// `text` with its parts in backticks drawn as commands, in the accent, without the backticks.
pub(super) fn marked(text: &str, style: Style, theme: &Theme) -> Vec<Span<'static>> {
    text.split('`')
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
        .map(|(index, part)| {
            let style = if index % 2 == 1 {
                theme.style(Role::Accent)
            } else {
                style
            };
            Span::styled(part.to_owned(), style)
        })
        .collect()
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
    let _ = draw(form, plan, theme, &mut buffer);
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
