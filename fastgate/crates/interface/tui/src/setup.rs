//! The setup screen: one page for each choice, each option on its own row with what it means and
//! a sketch of what it does on this machine, the recommended option already picked. Then a page
//! with every pick and what saving would write, and a last page with what was saved and what to do
//! next. A new install opens on a welcome page. It knows no setting: the caller hands it the
//! choices, says what saving would write, and saves. The screen draws itself in the theme that the
//! theme choice has picked, so moving through the themes shows each.

mod draw;
mod form;

#[cfg(test)]
mod tests;

pub use form::{
    Choice, Form, Kind, Lane, Meter, Move, Opt, Page, Part, Row, Section, Sketch, Step, Welcome,
};

use crate::screen::Owned;
use crate::theme::{Scheme, Theme};
use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};

/// What saving the picks would write, one line each, or a line that says nothing would change.
pub type Plan<'a> = &'a dyn Fn(&Form) -> Vec<String>;

/// Saves the picks and says what was saved and what to do next, for the last page.
pub type Save<'a> = &'a mut dyn FnMut(&Form) -> Vec<Section>;

/// Asks each choice on this terminal. `Some` with the picks once the person saved them and closed
/// the last page, `None` when they left before saving. The terminal is given back on every way
/// out, a panic included.
pub fn ask(form: Form, plan: Plan<'_>, save: Save<'_>) -> std::io::Result<Option<Form>> {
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
            Step::Save => {
                let done = save(&form);
                form.saved(done);
            }
            Step::Close => return Ok(Some(form)),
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
        KeyCode::Up | KeyCode::Char('k') => Move::Up,
        KeyCode::Down | KeyCode::Char('j') => Move::Down,
        KeyCode::Enter | KeyCode::Tab | KeyCode::Char(' ') => Move::Next,
        KeyCode::Backspace | KeyCode::BackTab => Move::Back,
        KeyCode::Right | KeyCode::Char('l') => Move::Right,
        KeyCode::Left | KeyCode::Char('h') => Move::Left,
        KeyCode::Char('r') => Move::Recommended,
        KeyCode::Esc | KeyCode::Char('q') => Move::Leave,
        _ => return None,
    })
}
