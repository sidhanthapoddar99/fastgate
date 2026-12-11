//! Config: every key in force for the folder in view, with its source, masked as `config show`
//! masks it.

use crate::app::App;
use crate::fmt;
use crate::widgets::{self, card};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};

pub(super) fn rows(app: &App) -> usize {
    app.status
        .as_ref()
        .and_then(|s| s.config.read())
        .map_or(0, |c| c.rows.len())
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let inner = card(f, area, &format!("Config for {}", s.folder.display()), t);
    let Some(c) = widgets::part(f, inner, &s.config, t) else {
        return;
    };
    let [head, body] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(inner);
    let mut lines = vec![Line::from(vec![
        Span::styled("file ", t.s_dim()),
        Span::styled(c.file.display().to_string(), t.s_text()),
        Span::styled(
            format!("  ·  read {}", fmt::ago(c.read_at_ms, app.now_ms)),
            t.s_faint(),
        ),
    ])];
    lines.extend(
        c.warnings
            .iter()
            .map(|w| Line::styled(w.clone(), t.s(t.warn()))),
    );
    widgets::text(f, head, lines);
    let rows: Vec<Row> = c
        .rows
        .iter()
        .map(|r| {
            let overrides = if r.overrides > 0 {
                format!("over {}", r.overrides)
            } else {
                String::new()
            };
            Row::new(vec![
                Cell::from(r.key.clone()),
                Cell::from(r.value.clone()),
                Cell::from(Span::styled(r.source.clone(), t.s_dim())),
                Cell::from(Span::styled(overrides, t.s_faint())),
            ])
        })
        .collect();
    widgets::table(
        f,
        body,
        &["key", "value", "source", ""],
        &[
            Constraint::Max(36),
            Constraint::Fill(1),
            Constraint::Max(28),
            Constraint::Length(7),
        ],
        rows,
        Some(app.selected()),
        t,
    );
}
