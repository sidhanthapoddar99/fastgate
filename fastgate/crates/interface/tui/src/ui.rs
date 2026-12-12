//! The frame around every page: the header, the side menu, the page title, the footer and the
//! overlays.

use crate::app::{App, Overlay, Tone};
use crate::fmt;
use crate::pages::Page;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

const NAV_W: u16 = 22;
pub(crate) const MIN_W: u16 = 80;
pub(crate) const MIN_H: u16 = 20;

pub(crate) fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let t = &app.theme;
    f.render_widget(Block::default().style(t.base()), area);
    if area.width < MIN_W || area.height < MIN_H {
        let lines = vec![
            Line::styled("fastgate needs a little more room", t.s_bold()),
            Line::styled(
                format!("this window is {}×{}", area.width, area.height),
                t.s_dim(),
            ),
            Line::styled(
                format!("make it at least {MIN_W}×{MIN_H}; q quits"),
                t.s_dim(),
            ),
        ];
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), area);
        return;
    }
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .areas(area);
    let [nav, main] =
        Layout::horizontal([Constraint::Length(NAV_W), Constraint::Min(0)]).areas(body);
    header(f, head, app);
    sidebar(f, nav, app);
    page(f, main, app);
    footer(f, foot, app);
    match &app.overlay {
        Some(Overlay::Help) => crate::overlay::help(f, area, app),
        Some(Overlay::Run(view)) => {
            // The whole body, so the page under it never shows through.
            f.render_widget(Clear, body);
            f.render_widget(Block::default().style(t.base()), body);
            crate::overlay::run(f, body, app, view);
        }
        None => {}
    }
}

fn header(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let row = Rect::new(area.x + 2, area.y, area.width.saturating_sub(4), 1);
    let mut left = vec![
        Span::styled("◆ ", t.s_accent()),
        Span::styled("fastgate", t.s_bold()),
    ];
    let right = match &app.status {
        Some(s) => {
            left.push(Span::styled(format!("  {}", s.fastgate), t.s_faint()));
            if let Some(host) = &s.host {
                left.push(Span::styled(format!("  ·  {host}"), t.s_dim()));
            }
            let updated = format!("updated {}", fmt::ago(s.at_ms, app.now_ms));
            // A new document comes every second; one much older means the reader is stuck, and
            // every number on the page is that old.
            if app.now_ms.saturating_sub(s.at_ms) > STALE_MS {
                Span::styled(format!("stale · {updated}"), t.s(t.warn()))
            } else {
                Span::styled(updated, t.s_dim())
            }
        }
        None => Span::styled("reading…", t.s_dim()),
    };
    if let Some(project) = &app.filter {
        left.push(Span::styled(
            format!("  ·  project {project}"),
            t.s(t.info()),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(left)), row);
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), row);
}

/// A document older than this is drawn as stale.
const STALE_MS: u64 = 3_000;

fn sidebar(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let inner = crate::widgets::card(f, area, "", t);
    for (i, page) in Page::ALL.into_iter().enumerate() {
        let y = inner.y + u16::try_from(i).unwrap_or(0);
        if y >= inner.y + inner.height {
            break;
        }
        let rect = Rect::new(inner.x, y, inner.width, 1);
        let current = page == app.page;
        let style = if current {
            Style::default()
                .fg(t.text())
                .bg(t.raised())
                .add_modifier(Modifier::BOLD)
        } else {
            t.s_dim()
        };
        let badge = badge(app, page);
        let bg = style.bg.unwrap_or(t.panel());
        // The hotkey leads and the count sits at the right edge, so the two never read as one
        // number.
        let tail = badge.as_ref().map_or(0, |(b, _)| b.chars().count() + 1);
        let width = (inner.width as usize).saturating_sub(5 + tail);
        let label = fmt::fit(page.title(), width);
        let mut spans = vec![
            Span::styled(if current { "▌" } else { " " }, t.s_accent()),
            Span::styled(
                format!(" {} ", page.hotkey()),
                Style::default().fg(t.faint()).bg(bg),
            ),
            Span::styled(format!("{label:<width$}"), style),
        ];
        if let Some((text, color)) = badge {
            spans.push(Span::styled(
                format!(" {text}"),
                Style::default().fg(color).bg(bg),
            ));
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            rect,
        );
    }
}

/// A count beside the pages that have something to see.
fn badge(app: &App, page: Page) -> Option<(String, ratatui::style::Color)> {
    let t = &app.theme;
    let s = app.status.as_ref()?;
    match page {
        Page::Now => {
            let n = s.queue.read()?.runs();
            (n > 0).then(|| (n.to_string(), t.ok()))
        }
        Page::Queue => {
            let n = s.queue.read()?.waiting.len();
            (n > 0).then(|| (n.to_string(), t.warn()))
        }
        Page::Settings => {
            let off = s
                .capabilities
                .iter()
                // Only a capability known to be off: an unknown one is not something to turn on.
                .filter(|c| c.state == fastgate_status::Switch::Off)
                .count();
            (off > 0).then(|| (off.to_string(), t.warn()))
        }
        _ => None,
    }
}

fn page(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let [title, content] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(area);
    let blurb_w = (area.width as usize).saturating_sub(app.page.title().len() + 6);
    let line = Line::from(vec![
        Span::raw("  "),
        Span::styled(app.page.title(), t.s_bold()),
        Span::styled(
            format!("   {}", fmt::fit(app.page.blurb(), blurb_w)),
            t.s_faint(),
        ),
    ]);
    f.render_widget(Paragraph::new(vec![Line::default(), line]), title);
    let content = Rect::new(
        content.x + 1,
        content.y,
        content.width.saturating_sub(2),
        content.height,
    );
    if app.status.is_none() {
        f.render_widget(Paragraph::new(Span::styled("reading…", t.s_dim())), content);
        return;
    }
    app.page.draw(f, content, app);
}

fn footer(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let [status, keys] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let pad = |r: Rect| Rect::new(r.x + 2, r.y, r.width.saturating_sub(4), 1);
    if app.searching {
        let line = Line::from(vec![
            Span::styled("search: ", t.s_accent()),
            Span::styled(format!("{}▏", app.search), t.s_text()),
        ]);
        f.render_widget(Paragraph::new(line), pad(status));
    } else if let Some((text, tone)) = &app.toast {
        let (glyph, color) = match tone {
            Tone::Good => ("✓", t.ok()),
            Tone::Bad => ("✗", t.bad()),
        };
        let text = fmt::fit(text, pad(status).width.saturating_sub(3) as usize);
        f.render_widget(
            Paragraph::new(Span::styled(format!("{glyph} {text}"), t.s(color))),
            pad(status),
        );
    }
    let chips: Vec<(&str, &str)> = match &app.overlay {
        Some(Overlay::Run(_)) => vec![
            ("← →", "target"),
            ("↑↓", "scroll the log"),
            ("Esc", "close"),
        ],
        Some(Overlay::Help) => vec![("Esc", "close")],
        None => page_chips(app.page),
    };
    let mut spans = Vec::new();
    for (key, label) in chips {
        spans.push(Span::styled(
            format!(" {key} "),
            t.s_accent().add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!("{label}  "), t.s_dim()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), pad(keys));
}

/// The keys the footer names for a page.
fn page_chips(page: Page) -> Vec<(&'static str, &'static str)> {
    let mut chips = vec![("1-9", "pages"), ("↑↓", "rows")];
    match page {
        Page::History => chips.extend([("⏎", "open run"), ("/", "search")]),
        Page::Settings => chips.push(("⏎", "use theme")),
        _ => {}
    }
    chips.extend([
        ("p", "project"),
        ("r", "refresh"),
        ("?", "help"),
        ("q", "quit"),
    ]);
    chips
}
