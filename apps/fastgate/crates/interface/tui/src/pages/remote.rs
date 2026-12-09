//! Remote hosts: each named host, reachable or not, and the work running there. fastgate runs
//! nowhere else yet, so the document says none is configured.

use crate::app::App;
use crate::widgets::{self, card};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let inner = card(f, area, "Remote hosts", t);
    let lines = if s.remote.hosts.is_empty() {
        vec![
            Line::styled(
                match s.remote.state.as_str() {
                    "none-configured" => {
                        "No remote host is configured: fastgate runs only on this machine."
                            .to_owned()
                    }
                    other => format!("{other}: fastgate runs only on this machine."),
                },
                t.s_text(),
            ),
            Line::default(),
            Line::styled(
                "When remote runs exist, each host shows here with whether it can be reached,",
                t.s_dim(),
            ),
            Line::styled(
                "its fastgate version, its free room and what runs there.",
                t.s_dim(),
            ),
        ]
    } else {
        s.remote
            .hosts
            .iter()
            .map(|h| Line::styled(h.clone(), t.s_text()))
            .collect()
    };
    widgets::text(f, inner, lines);
}
