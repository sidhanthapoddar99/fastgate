//! The part of each page between the row of steps and the keys.

use super::super::form::{Choice, Form, Page, Section, Sketch, Welcome};
use super::{MARGIN, marked, sketch, wrap};
use crate::logo::Terminal;
use crate::theme::{Role, Theme};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// The page's lines at `width` columns that fit in `room` rows, and the option each line shows,
/// if any. A choice's page taller than that scrolls so its options show whole.
pub(super) fn lines(
    form: &Form,
    plan: &[String],
    theme: &Theme,
    width: usize,
    room: usize,
) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
    let (lines, tags) = match form.page() {
        Page::Welcome => untagged(
            form.welcome()
                .map(|w| welcome(w, theme, width, room))
                .unwrap_or_default(),
        ),
        Page::Choice(at) => fitted(&form.choices[at], theme, width, room, true),
        Page::Review => untagged(review(form, plan, theme, width)),
        Page::Done => untagged(sections(form.done(), theme, width)),
    };
    scrolled(lines, tags, room)
}

/// A choice's page without its title, as the live view shows it in a box of `width` and `room`
/// rows that has the title on its edge.
pub(crate) fn choice_page(
    choice: &Choice,
    theme: &Theme,
    width: usize,
    room: usize,
) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
    let (lines, tags) = fitted(choice, theme, width, room, false);
    scrolled(lines, tags, room)
}

/// A choice's page with air between its options and its bars where `room` rows hold that, else
/// close together. Without its title, a page with air starts on a blank line in its place.
fn fitted(
    choice: &Choice,
    theme: &Theme,
    width: usize,
    room: usize,
    titled: bool,
) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
    let page = |choice: &Choice, airy: bool| {
        let (mut lines, mut tags) = self::choice(choice, theme, width, airy);
        match (titled, airy) {
            (true, _) => {}
            (false, true) => lines[0] = Line::default(),
            (false, false) => {
                lines.remove(0);
                tags.remove(0);
            }
        }
        (lines, tags)
    };
    // The tallest of the options decides, so a move between them never changes the spacing.
    let tall = |picked| {
        let choice = Choice {
            picked,
            ..choice.clone()
        };
        page(&choice, true).0.len()
    };
    let airy = rows(choice).iter().all(|row| tall(row.shown) <= room);
    let (mut lines, mut tags) = page(choice, airy);
    if lines.len() > room && marked_choice(choice) {
        let first = tags.iter().position(Option::is_some).unwrap_or(0);
        let skip = (lines.len() - room).min(first);
        lines.drain(..skip);
        tags.drain(..skip);
    }
    (lines, tags)
}

fn marked_choice(choice: &Choice) -> bool {
    matches!(&choice.options[choice.picked].sketch,Some(Sketch::Meter(m)) if m.marks.is_some())
}

/// The `room` rows that show the options whole, from the top where they fit.
fn scrolled(
    lines: Vec<Line<'static>>,
    tags: Vec<Option<usize>>,
    room: usize,
) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
    let first = tags.iter().position(Option::is_some);
    let last = tags.iter().rposition(Option::is_some);
    let top = match (first, last) {
        (Some(start), Some(end)) => (end + 1).saturating_sub(room).min(start),
        _ => 0,
    };
    let lines = lines.into_iter().skip(top).take(room).collect();
    (lines, tags.into_iter().skip(top).take(room).collect())
}

fn untagged(lines: Vec<Line<'static>>) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
    let tags = vec![None; lines.len()];
    (lines, tags)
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
/// picked one does on this machine; and the option each line shows.
fn choice(
    choice: &Choice,
    theme: &Theme,
    width: usize,
    airy: bool,
) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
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
    let mut tags = vec![None; out.len()];
    let mut above = None;
    for (line, option) in options(choice, theme, width) {
        if airy && above.is_some_and(|above| above != option) {
            out.push(Line::default());
            tags.push(None);
        }
        above = Some(option);
        out.push(line);
        tags.push(Some(option));
    }
    let drawn = if choice.theme {
        sketch::theme(theme)
    } else {
        let picked = &choice.options[choice.picked];
        picked
            .sketch
            .as_ref()
            .map(|s| sketch::lines(s, theme, text_width, airy))
            .unwrap_or_default()
    };
    if !drawn.is_empty() {
        out.extend(vec![Line::default(); 1 + usize::from(airy)]);
        out.extend(wrap(&choice.shows, text_width).into_iter().map(|part| {
            Line::from(vec![
                Span::raw(MARGIN),
                Span::styled(part, theme.style(Role::Dim)),
            ])
        }));
        out.extend(airy.then(Line::default));
        out.extend(drawn);
    }
    tags.resize(out.len(), None);
    (out, tags)
}

/// One row for each option: the mark, the label, `recommended`, and what it means, wrapped in its
/// own column. Options that share a row show as one, with the one in view between arrows before
/// its meaning. On a narrow screen the meaning goes under the label.
fn options(choice: &Choice, theme: &Theme, width: usize) -> Vec<(Line<'static>, usize)> {
    let rows = rows(choice);
    let label_width = rows
        .iter()
        .map(|r| r.label.chars().count())
        .max()
        .unwrap_or(0);
    // `  › ● ` before the label, two spaces after it and after the tag.
    let lead = MARGIN.len() + 4 + label_width + 2 + TAG.len() + 2;
    let marked_bar = marked_choice(choice);
    let beside = width.saturating_sub(lead + 1) >= if marked_bar { 18 } else { 24 };
    let (column, indent) = if beside {
        (width.saturating_sub(lead + 1), lead)
    } else {
        (width.saturating_sub(MARGIN.len() + 6), MARGIN.len() + 6)
    };
    let mut out = Vec::new();
    for row in rows {
        let says = match (choice.options[row.shown].warns, row.picked) {
            (true, _) => theme.style(Role::Warn),
            (false, true) => theme.style(Role::Text),
            (false, false) => theme.style(Role::Dim),
        };
        let mut head = head(&row, label_width, theme);
        let mut parts = wrap(&meaning(choice, &row), column).into_iter();
        if beside {
            head.extend(marked(&parts.next().unwrap_or_default(), says, theme));
        }
        out.push((Line::from(head), row.shown));
        out.extend(parts.map(|part| {
            let mut spans = vec![Span::raw(" ".repeat(indent))];
            spans.extend(marked(&part, says, theme));
            (Line::from(spans), row.shown)
        }));
        // The row a person is on shows where its option stands between the first and the last.
        if row.picked && row.shared {
            let line = sketch::slider(choice, indent, column, theme);
            out.extend(line.map(|line| (line, row.shown)));
        }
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
            theme.style(Role::Ok),
        ),
    ]
}

/// What the row's option means; a shared row first names the option in view between arrows.
fn meaning(choice: &Choice, row: &Shown) -> String {
    let option = &choice.options[row.shown];
    if option.warns
        && !row.picked
        && matches!(option.sketch,Some(Sketch::Meter(ref m)) if m.marks.is_some())
    {
        return if row.shared {
            format!("‹ {} ›", option.label)
        } else {
            String::new()
        };
    }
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
