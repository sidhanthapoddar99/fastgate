//! What opens over a page: the keys, and one finished run with its targets, its failed cases and
//! the end of a target's log.

use crate::app::{App, RunView};
use crate::fmt;
use crate::theme::CROSS;
use crate::widgets::{self, card};
use fastgate_base::format;
use fastgate_status::RunResult;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, Paragraph, Row};

/// The keys, and the promise that the view only reads.
const KEYS: [(&str, &str); 14] = [
    ("1 … 9", "open a page"),
    ("Tab  ← →", "the next or the last page"),
    ("↑ ↓  j k", "move through rows; PgUp PgDn, g G jump"),
    ("Enter", "History: open a run · Settings: use a theme"),
    ("/", "History: search runs, targets and failed cases"),
    (
        "p",
        "one project, then the next; every project after the last",
    ),
    ("r", "read everything again now, the build disk too"),
    ("?", "this help"),
    (
        "Esc",
        "close what is open, else clear the search, else the filter",
    ),
    ("q", "quit"),
    ("", ""),
    (
        "",
        "The view only reads: each change is a fastgate command,",
    ),
    (
        "",
        "and Settings names the one for each capability. A value",
    ),
    ("", "that could not be read shows as unknown, never as 0."),
];

/// The keys, in a box sized to them in the middle of `area`.
pub(crate) fn help(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let (w, h) = (74.min(area.width), (KEYS.len() as u16 + 2).min(area.height));
    let box_ = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, box_);
    let inner = card(f, box_, "Keys", t);
    let lines: Vec<Line> = KEYS
        .iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!("{k:<12}"), t.s_accent()),
                Span::styled((*v).to_owned(), t.s_text()),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

/// The open run over the whole of `area`.
pub(crate) fn run(f: &mut Frame, area: Rect, app: &App, view: &RunView) {
    let t = &app.theme;
    let run = app
        .status
        .as_ref()
        .and_then(|s| s.history.read())
        .and_then(|h| h.runs.iter().find(|r| r.id == view.run));
    let inner = card(f, area, &format!("Run {}", view.run), t);
    let Some(run) = run else {
        let gone = "the store no longer keeps this run";
        widgets::text(f, inner, vec![Line::styled(gone, t.s_dim())]);
        return;
    };
    let failures = run.failures.len().min(6) as u16;
    let [head, targets, cases, title, log] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(run.targets.len().min(6) as u16 + 2),
        Constraint::Length(failures + 2),
        Constraint::Length(1),
        Constraint::Min(3),
    ])
    .areas(inner);
    widgets::text(f, head, vec![Line::styled(about(run), t.s_dim())]);
    target_table(f, targets, run, view, app);
    widgets::text(f, cases, failed_cases(run, failures as usize, app));
    widgets::text(
        f,
        title,
        vec![Line::styled(log_title(run, view), t.s_faint())],
    );
    log_tail(f, log, view, app);
}

/// The run's project, worktree, commit, version and filter.
fn about(run: &RunResult) -> String {
    let commit = run
        .commit
        .as_deref()
        .map_or_else(|| "–".into(), |c| fmt::fit(c, 12));
    let filter = run
        .filter
        .as_ref()
        .map(|x| format!(" · filter {x}"))
        .unwrap_or_default();
    format!(
        "{} · {} · commit {commit} · fastgate {}{filter}",
        run.project, run.worktree, run.fastgate
    )
}

/// Each target's result, time and peak memory, the one whose log shows selected.
fn target_table(f: &mut Frame, area: Rect, run: &RunResult, view: &RunView, app: &App) {
    let t = &app.theme;
    let rows: Vec<Row> = run
        .targets
        .iter()
        .map(|x| {
            let color = match x.status.as_str() {
                "passed" => t.ok(),
                "failed" => t.bad(),
                _ => t.warn(),
            };
            let early = if x.complete { "" } else { "stopped early" };
            Row::new(vec![
                Cell::from(Span::styled(x.status.clone(), t.s(color))),
                Cell::from(x.target.clone()),
                Cell::from(format::duration(x.wall_ms)),
                widgets::cell(fmt::known(x.peak_bytes, format::bytes), t),
                Cell::from(Span::styled(early, t.s_dim())),
            ])
        })
        .collect();
    widgets::table(
        f,
        area,
        &["result", "target", "time", "peak", ""],
        &[
            Constraint::Length(8),
            Constraint::Max(28),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Fill(1),
        ],
        rows,
        Some(view.target),
        t,
    );
}

/// The first `shown` failed cases, each with its attempt and time.
fn failed_cases(run: &RunResult, shown: usize, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let mut lines = vec![Line::styled(crate::pages::history_cases(run), t.s_dim())];
    lines.extend(run.failures.iter().take(shown).map(|c| {
        let attempt = format!(
            " (attempt {}, {})",
            c.attempt,
            fmt::known(c.duration_ms, format::duration)
        );
        Line::from(vec![
            Span::styled(format!("{CROSS} "), t.s(t.bad())),
            Span::styled(format!("{} · {}", c.target, c.case_id), t.s_text()),
            Span::styled(attempt, t.s_faint()),
        ])
    }));
    lines
}

/// Whose log shows, and where it is.
fn log_title(run: &RunResult, view: &RunView) -> String {
    match run.targets.get(view.target) {
        Some(x) => match &x.log {
            Some(path) => format!("── the end of {}'s log · {path}", x.target),
            None => format!("── {} kept no log", x.target),
        },
        None => "── log".to_owned(),
    }
}

/// The end of the chosen target's log, scrolled up by `view.scroll` lines.
fn log_tail(f: &mut Frame, area: Rect, view: &RunView, app: &App) {
    let t = &app.theme;
    let text = match &view.log {
        None => return,
        Some(Err(why)) => {
            let line = Line::styled(format!("log: {why}"), t.s_dim());
            widgets::text(f, area, vec![line]);
            return;
        }
        Some(Ok(text)) => text,
    };
    let rows = screen_rows(text, area.width as usize);
    let end = rows.len().saturating_sub(view.scroll.min(rows.len()));
    let start = end.saturating_sub(area.height as usize);
    let shown: Vec<Line> = rows[start..end]
        .iter()
        .map(|l| Line::styled(l.clone(), t.s_text()))
        .collect();
    f.render_widget(Paragraph::new(shown), area);
}

/// A log as screen rows `width` wide: colour and other escape sequences removed, tabs expanded,
/// and long lines wrapped, so nothing is cut off and no code shows as text.
pub(crate) fn screen_rows(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in text.lines() {
        let plain: Vec<char> = plain(line).chars().collect();
        if plain.is_empty() {
            rows.push(String::new());
        }
        rows.extend(plain.chunks(width).map(|chunk| chunk.iter().collect()));
    }
    rows
}

/// One log line as a terminal would show its text: escape sequences dropped, tabs expanded to the
/// next multiple of 8, and other control characters dropped.
pub(crate) fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // A control sequence ends at its final byte, `@` to `~`.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // An operating-system command ends at BEL or at ESC `\`.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => {
                let col = out.chars().count();
                out.extend(std::iter::repeat_n(' ', 8 - col % 8));
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{plain, screen_rows};

    #[test]
    fn a_log_line_shows_its_text_without_codes_and_with_tabs_expanded() {
        assert_eq!(plain("\u{1b}[31merror\u{1b}[0m: x"), "error: x");
        assert_eq!(
            plain("\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{1b}\\ end"),
            "link end"
        );
        assert_eq!(plain("a\tb"), "a       b");
        assert_eq!(plain("12345678\tc"), "12345678        c");
        assert_eq!(plain("done\r"), "done");
    }

    #[test]
    fn a_long_log_line_wraps_instead_of_being_cut() {
        assert_eq!(
            screen_rows("abcdefgh\n\nxy", 3),
            ["abc", "def", "gh", "", "xy"]
        );
    }
}
