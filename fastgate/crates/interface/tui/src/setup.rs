//! The setup screen: a short list of choices, each with what it does for the person and what it
//! costs, the recommended option already picked. It knows no setting: the caller hands it the
//! choices and says what saving them would write, and it hands the picks back. The screen draws
//! itself in the theme that the theme choice has picked, so moving through the themes shows each.

mod draw;
mod form;

#[cfg(test)]
mod tests;

pub use form::{Choice, Form, Move, Step};

use crate::screen::Owned;
use crate::theme::{Scheme, Theme};
use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};

/// What saving the picks would write, one line each, or a line that says nothing would change.
pub type Plan<'a> = &'a dyn Fn(&Form) -> Vec<String>;

/// Asks each choice on this terminal. `Some` with the picks when the person saves, `None` when they
/// leave. The terminal is given back on every way out, a panic included.
pub fn ask(form: Form, plan: Plan<'_>) -> std::io::Result<Option<Form>> {
    let mut form = form;
    let mut screen = Owned::enter()?;
    loop {
        let lines = plan(&form);
        let theme = Theme::detect(form.scheme().unwrap_or(Scheme::Violet));
        screen.draw_with(|buffer| draw::draw(&form, &lines, &theme, buffer))?;
        let Event::Key(key) = read()? else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let Some(asked) = mapped(key.code, key.modifiers) else {
            continue;
        };
        match form.step(asked) {
            Step::Stay => {}
            Step::Save => return Ok(Some(form)),
            Step::Leave => return Ok(None),
        }
    }
}

/// The move a key asks for. Ctrl-C leaves, because raw mode turns it into a key.
fn mapped(code: KeyCode, modifiers: KeyModifiers) -> Option<Move> {
    if modifiers.contains(KeyModifiers::CONTROL) {
        return (code == KeyCode::Char('c')).then_some(Move::Leave);
    }
    Some(match code {
        KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => Move::Up,
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => Move::Down,
        KeyCode::Right | KeyCode::Char(' ' | 'l') => Move::Next,
        KeyCode::Left | KeyCode::Char('h') => Move::Back,
        KeyCode::Char('r') => Move::Recommended,
        KeyCode::Enter => Move::Save,
        KeyCode::Esc | KeyCode::Char('q') => Move::Leave,
        _ => return None,
    })
}
