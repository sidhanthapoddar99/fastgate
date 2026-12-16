//! The setup screen: one page for each choice, each option on its own row with what it means and
//! a sketch of what it does on this machine, the recommended option already picked. Then a page
//! with every pick and what saving would write, and a last page with what was saved and what to do
//! next. A new install opens on a welcome page. It knows no setting: the caller hands it the
//! choices, says what saving would write, and saves. The screen draws itself in the theme that the
//! theme choice has picked, so moving through the themes shows each.

pub(crate) mod draw;
mod form;

#[cfg(test)]
mod tests;

pub use form::{
    Choice, Form, Kind, Lane, Meter, Move, Opt, Page, Part, Row, Section, Sketch, Step, Welcome,
};

use crate::screen::Owned;
use crate::theme::{Scheme, Theme};
use draw::Hit;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind, read,
};

/// What saving the picks would write, one line each, or a line that says nothing would change.
pub type Plan<'a> = &'a dyn Fn(&Form) -> Vec<String>;

/// Saves the picks and says what was saved and what to do next, for the last page.
pub type Save<'a> = &'a mut dyn FnMut(&Form) -> Vec<Section>;

/// How the screen ended.
#[derive(Debug)]
pub enum Ended {
    /// Left before saving: nothing was written.
    Left,
    /// Saved, then closed.
    Closed(Form),
    /// Saved, then closed to open the live view.
    Opens(Form),
}

/// Asks each choice on this terminal until the person saves and closes the last page, or leaves
/// before saving. The terminal is given back on every way out, a panic included.
pub fn ask(form: Form, plan: Plan<'_>, save: Save<'_>) -> std::io::Result<Ended> {
    let mut form = form;
    let mut screen = Owned::enter_with_mouse()?;
    let mut hits = Vec::new();
    let mut changed = true;
    loop {
        if changed {
            let lines = plan(&form);
            let theme = Theme::detect(form.scheme().unwrap_or(Scheme::Violet));
            screen.draw_with(|buffer| hits = draw::draw(&form, &lines, &theme, buffer))?;
        }
        // The mouse also reports moves, which change nothing, so only a move redraws.
        let asked = match read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => mapped(key.code, key.modifiers),
            Event::Mouse(mouse) => clicked(mouse, &hits),
            Event::Resize(..) => {
                changed = true;
                continue;
            }
            _ => None,
        };
        changed = asked.is_some();
        let Some(asked) = asked else { continue };
        match form.step(asked) {
            Step::Stay => {}
            Step::Save => {
                let done = save(&form);
                form.saved(done);
            }
            Step::Close => return Ok(Ended::Closed(form)),
            Step::Open => return Ok(Ended::Opens(form)),
            Step::Leave => return Ok(Ended::Left),
        }
    }
}

/// The move a key asks for. Ctrl-C leaves, because raw mode turns it into a key. Every move has a
/// letter as well as an arrow, for a keyboard without arrows: WASD, and h j k l.
fn mapped(code: KeyCode, modifiers: KeyModifiers) -> Option<Move> {
    if modifiers.contains(KeyModifiers::CONTROL) {
        return (code == KeyCode::Char('c')).then_some(Move::Leave);
    }
    Some(match code {
        KeyCode::Up | KeyCode::Char('k' | 'w') => Move::Up,
        KeyCode::Down | KeyCode::Char('j' | 's') => Move::Down,
        KeyCode::Enter | KeyCode::Tab | KeyCode::Char(' ') => Move::Next,
        KeyCode::Backspace | KeyCode::BackTab | KeyCode::Char('b') => Move::Back,
        KeyCode::Right | KeyCode::Char('l' | 'd') => Move::Right,
        KeyCode::Left | KeyCode::Char('h' | 'a') => Move::Left,
        KeyCode::PageUp => Move::More,
        KeyCode::PageDown => Move::Less,
        KeyCode::Char('r') => Move::Recommended,
        KeyCode::Esc | KeyCode::Char('q') => Move::Leave,
        _ => return None,
    })
}

/// The move a mouse event asks for: a click on a step's name or an option, or the wheel.
fn clicked(mouse: MouseEvent, hits: &[Hit]) -> Option<Move> {
    match mouse.kind {
        MouseEventKind::ScrollUp => Some(Move::Up),
        MouseEventKind::ScrollDown => Some(Move::Down),
        MouseEventKind::Down(MouseButton::Left) => hits
            .iter()
            .find(|h| h.row == mouse.row && h.columns.contains(&mouse.column))
            .map(|h| h.asks),
        _ => None,
    }
}
