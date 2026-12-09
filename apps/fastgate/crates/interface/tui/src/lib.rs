//! The live view: a full-screen terminal view of the machine status document. It draws the
//! document and holds no numbers of its own, so it cannot disagree with
//! `fastgate status --machine`. It only reads: a change is always a fastgate command.
//!
//! A reader thread asks for a new document about once a second, so a slow read never stops the
//! keys, and the screen is drawn only when a key, a document or the clock's second changes it.

mod app;
mod fmt;
mod overlay;
mod pages;
pub mod run;
pub mod settings;
mod theme;
mod ui;
mod widgets;

#[cfg(test)]
mod tests;

pub use app::{Actions, App};
pub use pages::Page;
pub use theme::{Scheme, Theme};

use fastgate_status::Status;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Where documents come from. It runs on the reader thread.
pub trait Source: Send + 'static {
    /// The document now.
    fn status(&mut self) -> Status;
    /// Reads every slow part again at the next look.
    fn refresh(&mut self);
    /// Whether the case lists are read: only while a page shows them, because one read walks
    /// every case the store keeps.
    fn want_cases(&mut self, wanted: bool);
}

/// How often the reader asks for a new document.
const EVERY: Duration = Duration::from_secs(1);
/// How long the screen waits for a key before it looks for a new document.
const KEY_WAIT: Duration = Duration::from_millis(250);

enum Ask {
    Refresh,
    Cases(bool),
}

/// Opens the view on this terminal until the person quits. The terminal is restored on every
/// way out, a panic included. A `note`, such as why the saved theme could not be read, shows until
/// the first key.
pub fn run(
    source: impl Source,
    actions: &dyn Actions,
    scheme: Scheme,
    note: Option<String>,
) -> std::io::Result<()> {
    let (docs_tx, docs) = mpsc::channel::<Status>();
    let (asks, asks_rx) = mpsc::channel::<Ask>();
    std::thread::Builder::new()
        .name("fastgate-tui-reader".into())
        .spawn(move || read_loop(source, &docs_tx, &asks_rx))?;
    let mut app = App::new(Theme::detect(scheme));
    app.toast = note.map(|n| (n, app::Tone::Bad));
    let mut term = ratatui::init();
    let result = screen_loop(&mut term, &mut app, actions, &docs, &asks);
    ratatui::restore();
    // The reader ends when it finds the channels closed; it is not waited for, because a read in
    // progress must not hold the terminal after the person quit.
    result
}

fn read_loop(mut source: impl Source, docs: &mpsc::Sender<Status>, asks: &mpsc::Receiver<Ask>) {
    loop {
        if docs.send(source.status()).is_err() {
            return;
        }
        match asks.recv_timeout(EVERY) {
            Ok(first) => {
                // Asks that queued behind this one are taken together, so presses of `r` that
                // came while a read ran cost one refresh.
                let mut refresh = false;
                for ask in std::iter::once(first).chain(asks.try_iter()) {
                    match ask {
                        Ask::Refresh => refresh = true,
                        Ask::Cases(wanted) => source.want_cases(wanted),
                    }
                }
                if refresh {
                    source.refresh();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn screen_loop(
    term: &mut ratatui::DefaultTerminal,
    app: &mut App,
    actions: &dyn Actions,
    docs: &mpsc::Receiver<Status>,
    asks: &mpsc::Sender<Ask>,
) -> std::io::Result<()> {
    let mut dirty = true;
    let mut drawn = Instant::now();
    let mut cases_shown = false;
    loop {
        app.now_ms = fastgate_base::time::now_ms();
        // A new document redraws at once; the clock alone ("updated 3s ago") redraws at most once
        // a second, so the screen is drawn about once a second, not once per document and tick.
        if dirty || drawn.elapsed() >= EVERY {
            term.draw(|f| ui::draw(f, app))?;
            dirty = false;
            drawn = Instant::now();
        }
        if event::poll(KEY_WAIT)? {
            // Take every waiting event before drawing again, so a burst costs one frame.
            loop {
                match event::read()? {
                    Event::Key(k) if k.kind != KeyEventKind::Release => {
                        app.on_key(k, actions);
                        dirty = true;
                    }
                    Event::Resize(..) => dirty = true,
                    _ => {}
                }
                if app.quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        while let Ok(status) = docs.try_recv() {
            app.status = Some(status);
            dirty = true;
        }
        if std::mem::take(&mut app.refresh_asked) {
            let _ = asks.send(Ask::Refresh);
        }
        let shown = app.shows_cases();
        if shown != cases_shown {
            cases_shown = shown;
            let _ = asks.send(Ask::Cases(shown));
        }
        if app.quit {
            return Ok(());
        }
    }
}
