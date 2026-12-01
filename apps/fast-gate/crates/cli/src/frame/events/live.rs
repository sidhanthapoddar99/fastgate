//! The live view, a person's default on a terminal: finished phases as lines that stay, a board
//! that redraws in place at most ten times a second while the run goes on, and at the end a
//! coloured line per target with the verdict. It draws the run's one progress model and its
//! settled document, so it shows nothing `--json` does not. `NO_COLOR`, a dumb terminal or a
//! stderr that is not a terminal give the same lines plainly, with no colour and no redraws.

#[cfg(test)]
mod tests;
mod view;

pub(super) use view::{selected, waited};

use super::{Printed, State};
use fast_gate_tui::run::{self, Line, Painter};
use fast_gate_tui::{Scheme, Theme};
use serde_json::Value;
use std::io::{self, IsTerminal, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the board redraws: ten times a second, which moves the spinner smoothly.
const REDRAW: Duration = Duration::from_millis(100);
/// How often the plain form looks for news, which it prints once each.
const LOOK: Duration = Duration::from_secs(1);

/// Whether text on a stream may take colour and redraws: a terminal that is not dumb, with no
/// `NO_COLOR` set.
fn colours(terminal: bool) -> bool {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let dumb = std::env::var("TERM").is_ok_and(|t| t == "dumb");
    terminal && !no_color && !dumb
}

/// The terminal's columns and rows, or a wide default when it cannot say.
fn size() -> (u16, u16) {
    run::size().unwrap_or((u16::MAX, 24))
}

/// The writer thread's view of the run on stderr.
pub(super) struct Screen {
    /// Redraws in place with colour; `None` prints the same lines plainly, each once.
    painter: Option<Painter<io::Stderr>>,
    theme: Option<Theme>,
    /// How many of the run's phases are on screen.
    phases: usize,
    spin: usize,
    /// What the plain form last printed of the queue, and whether it printed the failure.
    queue: Option<String>,
    failure: bool,
}

impl Screen {
    pub(super) fn new() -> Self {
        Self {
            painter: colours(io::stderr().is_terminal()).then(|| Painter::new(io::stderr())),
            theme: None,
            phases: 0,
            spin: 0,
            queue: None,
            failure: false,
        }
    }

    pub(super) fn every(&self) -> Duration {
        if self.painter.is_some() { REDRAW } else { LOOK }
    }

    /// Draws the run as it is now.
    pub(super) fn frame(&mut self, state: &Mutex<State>, now: Instant) {
        let Some((scheme, phases, board)) = self.read(state, now) else {
            return;
        };
        let theme = *self.theme.get_or_insert_with(|| Theme::inline(scheme));
        let (width, height) = size();
        let phases: Vec<Line<'static>> = phases
            .iter()
            .map(|p| run::phase(p, width, &theme))
            .collect();
        match self.painter.as_mut() {
            Some(painter) => {
                let lines = run::board(&board, self.spin, width, height, &theme);
                self.spin = self.spin.wrapping_add(1);
                let drawn = if phases.is_empty() {
                    Ok(())
                } else {
                    painter.above(&phases, width)
                };
                if drawn.and_then(|()| painter.draw(&lines, width)).is_err() {
                    // A terminal that stopped taking the board is left alone.
                    self.painter = None;
                }
            }
            None => self.print_news(&phases, &board, width, &theme),
        }
    }

    /// The scheme, the phases not yet shown and the board, read under the lock and drawn after.
    fn read(
        &mut self,
        state: &Mutex<State>,
        now: Instant,
    ) -> Option<(Scheme, Vec<fast_gate_tui::run::Said>, run::Board)> {
        let state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let p = &state.progress;
        let snap = p.snapshot(now)?;
        let phases = p.phases.get(self.phases..).unwrap_or_default().to_vec();
        self.phases = p.phases.len();
        let board = view::board(&snap, state.first.as_ref());
        Some((p.scheme(), phases, board))
    }

    /// The plain form: each new phase, the queue line when the run's place changes, and the first
    /// failure, each printed once.
    fn print_news(
        &mut self,
        phases: &[Line<'static>],
        board: &run::Board,
        width: u16,
        theme: &Theme,
    ) {
        let mut lines = phases.to_vec();
        let queued = board.now.verb == "Waiting";
        let place: Option<String> =
            queued.then(|| board.now.words.iter().map(|w| w.text.as_str()).collect());
        if place.is_some() && place != self.queue {
            lines.push(run::phase(&board.now, width, theme));
            self.queue = place;
        }
        if let Some(failure) = board.failure.as_ref().filter(|_| !self.failure) {
            lines.push(Line::from(failure.clone()));
            self.failure = true;
        }
        if !lines.is_empty() {
            let _ = io::stderr().lock().write_all(run::plain(&lines).as_bytes());
        }
    }

    /// A line some other part of the run printed: above the board, where it stays.
    pub(super) fn text(&mut self, text: &str) {
        let lines: Vec<Line<'static>> = text.lines().map(|l| Line::from(l.to_owned())).collect();
        match self.painter.as_mut() {
            Some(painter) => {
                if painter.above(&lines, size().0).is_err() {
                    self.painter = None;
                }
            }
            None => {
                let _ = io::stderr().lock().write_all(run::plain(&lines).as_bytes());
            }
        }
    }

    /// The run ended: the phases not yet shown are printed and the board goes, so the summary
    /// follows the lines that stay.
    pub(super) fn end(&mut self, state: &Mutex<State>) {
        let now = Instant::now();
        let Some((scheme, phases, _)) = self.read(state, now) else {
            return;
        };
        let theme = *self.theme.get_or_insert_with(|| Theme::inline(scheme));
        let width = size().0;
        let phases: Vec<Line<'static>> = phases
            .iter()
            .map(|p| run::phase(p, width, &theme))
            .collect();
        match self.painter.as_mut() {
            Some(painter) => {
                let _ = painter.above(&phases, width);
            }
            None if !phases.is_empty() => {
                let _ = io::stderr()
                    .lock()
                    .write_all(run::plain(&phases).as_bytes());
            }
            None => {}
        }
    }
}

/// The live view's end on stdout: a line per target, the verdict, `next` and the log, in colour
/// on a terminal that takes it.
pub(super) fn end(printed: &mut Printed, doc: &Value, scheme: Scheme, log: Option<&str>) {
    let summary = view::summary(doc, log);
    let theme = Theme::inline(scheme);
    let lines = run::summary(&summary, size().0, &theme);
    printed.stdout = if colours(io::stdout().is_terminal()) {
        run::ansi(&lines)
    } else {
        run::plain(&lines)
    };
}
