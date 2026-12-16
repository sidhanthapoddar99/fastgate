//! The part of each page between the row of steps and the keys.

use super::super::form::{Choice, Form, Page, Section, Welcome};
use super::{MARGIN, marked, sketch, wrap};
use crate::logo::Terminal;
use crate::theme::{Role, Theme};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// The page's lines at `width` columns that fit in `room` rows. A choice's page taller than that
/// scrolls so its options show whole.
pub(super) fn lines(
    form: &Form,
    plan: &[String],
    theme: &Theme,
    width: usize,
    room: usize,
) -> Vec<Line<'static>> {
    let (lines, keep) = match form.page() {
        Page::Welcome => (
            form.welcome()
                .map(|w| welcome(w, theme, width, room))
                .unwrap_or_default(),
            None,
        ),
        Page::Choice(at) => {
            let (lines, options) = choice(&form.choices[at], theme, width);
            (lines, Some(options))
        }
        Page::Review => (review(form, plan, theme, width), None),
        Page::Done => (sections(form.done(), theme, width), None),
    };
    let top = keep
        .map(|(start, end): (usize, usize)| end.saturating_sub(room).min(start))
        .unwrap_or(0);
    lines.into_iter().skip(top).take(room).collect()
}

/// The logo on the left where it fits beside the words, and what was installed.
fn welcome(welcome: &Welcome, theme: &Theme, width: usize, room: usize) -> Vec<Line<'static>> {
    /// The words need this many columns beside the logo, or the logo is left out.
    const WORDS: usize = 56;
    let terminal = Terminal {
        columns: 0,
        rows: 0,
        term: &welcome.term,
        locale: &welcome.locale,
    };
    let art = terminal.fitted(width.saturating_sub(WORDS + 4), room.saturating_sub(1));
    let Some(art) = art else {
        return sections(&welcome.sections, theme, width);
    };
    let art: Vec<&str> = art.lines().collect();
    let art_width = art.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let words = sections(&welcome.sections, theme, width - art_width - 4);
    // The words sit in the middle of the logo's height.
    let lead = art.len().saturating_sub(words.len()) / 2;
    (0..art.len().max(lead + words.len()))
        .map(|row| {
            let drawn = art.get(row).copied().unwrap_or("");
            let pad = art_width - drawn.chars().count();
            let mut spans = vec![
                Span::raw(MARGIN),
                Span::styled(drawn.to_owned(), theme.style(Role::Accent)),
                Span::raw(" ".repeat(pad + 2)),
            ];
            if let Some(line) = row.checked_sub(lead).and_then(|at| words.get(at)) {
                spans.extend(line.spans.iter().cloned());
            }
            Line::from(spans)
        })
        .collect()
}

/// Each section's title in bold, then its lines, a blank line between sections.
fn sections(sections: &[Section], theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for (index, section) in sections.iter().enumerate() {
        if index > 0 {
            out.push(Line::default());
        }
        out.push(Line::from(vec![
            Span::raw(MARGIN),
            Span::styled(section.title.clone(), theme.bold()),
        ]));
        for line in &section.lines {
            for part in wrap(line, width.saturating_sub(2 * MARGIN.len())) {
                let mut spans = vec![Span::raw(MARGIN.repeat(2))];
                spans.extend(marked(&part, theme.style(Role::Text), theme));
                out.push(Line::from(spans));
            }
        }
    }
    out
}

/// The title and what it is about, each option on its own row with what it means, and what the
/// picked one does on this machine; and the first and the last row of the options.
fn choice(choice: &Choice, theme: &Theme, width: usize) -> (Vec<Line<'static>>, (usize, usize)) {
    let text_width = width.saturating_sub(2 * MARGIN.len());
    let mut out = vec![Line::from(vec![
        Span::raw(MARGIN),
        Span::styled(
            choice.title.clone(),
            theme.bold().add_modifier(Modifier::UNDERLINED),
        ),
    ])];
    for part in wrap(&choice.helps, text_width) {
        let mut spans = vec![Span::raw(MARGIN)];
        spans.extend(marked(&part, theme.style(Role::Text), theme));
        out.push(Line::from(spans));
    }
    out.push(Line::default());
    let start = out.len();
    out.extend(options(choice, theme, width));
    let end = out.len();
    let drawn = if choice.theme {
        sketch::theme(theme)
    } else {
        let picked = &choice.options[choice.picked];
        picked
            .sketch
            .as_ref()
            .map(|s| sketch::lines(s, theme, text_width))
            .unwrap_or_default()
    };
    if !drawn.is_empty() {
        out.push(Line::default());
        out.push(Line::from(vec![
            Span::raw(MARGIN),
            Span::styled(choice.shows.clone(), theme.style(Role::Dim)),
        ]));
        out.extend(drawn);
    }
    (out, (start, end))
}

/// One row for each option: the mark, the label, `recommended`, and what it means, wrapped in its
/// own column. Options that share a row show as one, with the one in view between arrows before
/// its meaning. On a narrow screen the meaning goes under the label.
fn options(choice: &Choice, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let rows = rows(choice);
    let label_width = rows
        .iter()
        .map(|r| r.label.chars().count())
        .max()
        .unwrap_or(0);
    // `  › ● ` before the label, two spaces after it and after the tag.
    let lead = MARGIN.len() + 4 + label_width + 2 + TAG.len() + 2;
    let beside = width.saturating_sub(lead + 1) >= 24;
    let (column, indent) = if beside {
        (width.saturating_sub(lead + 1), lead)
    } else {
        (width.saturating_sub(MARGIN.len() + 6), MARGIN.len() + 6)
    };
    let mut out = Vec::new();
    for row in rows {
        let says = if row.picked {
            theme.style(Role::Text)
        } else {
            theme.style(Role::Dim)
        };
        let mut head = head(&row, label_width, theme);
        let mut parts = wrap(&meaning(choice, &row), column).into_iter();
        if beside {
            head.extend(marked(&parts.next().unwrap_or_default(), says, theme));
        }
        out.push(Line::from(head));
        out.extend(parts.map(|part| {
            let mut spans = vec![Span::raw(" ".repeat(indent))];
            spans.extend(marked(&part, says, theme));
            Line::from(spans)
        }));
    }
    out
}

/// The mark, the label and `recommended`, each in its column.
fn head(row: &Shown, label_width: usize, theme: &Theme) -> Vec<Span<'static>> {
    let label = if row.picked {
        theme.style(Role::Accent).add_modifier(Modifier::BOLD)
    } else {
        theme.style(Role::Text)
    };
    let tag = if row.recommended { TAG } else { "" };
    vec![
        Span::raw(MARGIN),
        Span::styled(
            if row.picked { "› " } else { "  " },
            theme.style(Role::Accent),
        ),
        Span::styled(if row.picked { "● " } else { "○ " }, label),
        Span::styled(format!("{:label_width$}  ", row.label), label),
        Span::styled(
            format!("{tag:width$}  ", width = TAG.len()),
            theme.style(Role::Dim),
        ),
    ]
}

/// What the row's option means; a shared row first names the option in view between arrows.
fn meaning(choice: &Choice, row: &Shown) -> String {
    let option = &choice.options[row.shown];
    if row.shared {
        format!("‹ {} ›  {}", option.label, option.says)
    } else {
        option.says.clone()
    }
}

const TAG: &str = "recommended";

/// One shown row: a single option, or the options that share a row.
struct Shown {
    label: String,
    /// The option whose meaning shows: the picked one in the row, else the row's first.
    shown: usize,
    picked: bool,
    recommended: bool,
    shared: bool,
}

fn rows(choice: &Choice) -> Vec<Shown> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < choice.options.len() {
        let (first, last) = choice.row_of(at);
        let row = choice.options[first].row.as_ref();
        let picked = (first..=last).contains(&choice.picked);
        out.push(Shown {
            label: row.map_or_else(|| choice.options[first].label.clone(), |r| r.name.clone()),
            shown: if picked {
                choice.picked
            } else {
                choice.entry(first)
            },
            picked,
            recommended: (first..=last).contains(&choice.recommended),
            shared: row.is_some(),
        });
        at = last + 1;
    }
    out
}

/// Every pick in a table, then what saving would write.
fn review(form: &Form, plan: &[String], theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let title_width = form
        .choices
        .iter()
        .map(|c| c.title.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = vec![Line::from(vec![
        Span::raw(MARGIN),
        Span::styled("Your picks", theme.bold()),
    ])];
    for choice in &form.choices {
        let mut spans = vec![
            Span::raw(MARGIN.repeat(2)),
            Span::styled(
                format!("{:title_width$}   ", choice.title),
                theme.style(Role::Text),
            ),
            Span::styled(
                choice.picked_label().to_owned(),
                theme.style(Role::Accent).add_modifier(Modifier::BOLD),
            ),
        ];
        if choice.picked == choice.recommended {
            spans.push(Span::styled("  recommended", theme.style(Role::Dim)));
        }
        out.push(Line::from(spans));
    }
    out.push(Line::default());
    out.push(Line::from(vec![
        Span::raw(MARGIN),
        Span::styled("Saving writes", theme.bold()),
    ]));
    for line in plan {
        for part in wrap(line, width.saturating_sub(2 * MARGIN.len())) {
            let mut spans = vec![Span::raw(MARGIN.repeat(2))];
            spans.extend(marked(&part, theme.style(Role::Dim), theme));
            out.push(Line::from(spans));
        }
    }
    out
}
