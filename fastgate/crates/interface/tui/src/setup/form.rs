//! The choices and the picks, with no I/O. Every change goes through [`Form::step`].

use crate::theme::Scheme;

/// One setting the person can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The caller's name for it, such as `reserve.cpu`.
    pub key: String,
    pub title: String,
    /// What it does for the person and what it costs, in a sentence or two.
    pub helps: String,
    /// The options, as shown. A choice has at least one.
    pub options: Vec<String>,
    /// The option fastgate recommends.
    pub recommended: usize,
    /// The option picked now.
    pub picked: usize,
    /// Whether the options are theme names, so the screen draws in the picked one.
    pub theme: bool,
}

impl Choice {
    /// The picked option's text.
    pub fn picked_label(&self) -> &str {
        &self.options[self.picked]
    }
}

/// The choices and which one has the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub choices: Vec<Choice>,
    at: usize,
}

/// What a key asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    /// The next option of the choice that has the keys, and the first after the last.
    Next,
    /// The option before it, and the last before the first.
    Back,
    /// Every choice back to its recommended option.
    Recommended,
    Save,
    Leave,
}

/// What follows a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Stay,
    Save,
    Leave,
}

impl Form {
    /// A form over `choices`, the first one with the keys. A choice with no options, or with an
    /// index past its options, is a caller's mistake, so it is dropped rather than drawn wrong.
    pub fn new(choices: Vec<Choice>) -> Self {
        let choices = choices
            .into_iter()
            .filter(|c| c.recommended < c.options.len() && c.picked < c.options.len())
            .collect();
        Self { choices, at: 0 }
    }

    /// The choice that has the keys.
    pub fn at(&self) -> usize {
        self.at
    }

    /// The theme that the theme choice has picked, if there is one and it names a theme.
    pub fn scheme(&self) -> Option<Scheme> {
        self.choices
            .iter()
            .find(|c| c.theme)
            .and_then(|c| Scheme::named(c.picked_label()))
    }

    /// The one move function: every change of the form goes through it.
    pub fn step(&mut self, asked: Move) -> Step {
        let count = self.choices.len();
        match asked {
            Move::Save => return Step::Save,
            Move::Leave => return Step::Leave,
            Move::Up if count > 0 => self.at = (self.at + count - 1) % count,
            Move::Down if count > 0 => self.at = (self.at + 1) % count,
            Move::Next | Move::Back if count > 0 => {
                let choice = &mut self.choices[self.at];
                let n = choice.options.len();
                choice.picked = match asked {
                    Move::Next => (choice.picked + 1) % n,
                    _ => (choice.picked + n - 1) % n,
                };
            }
            Move::Recommended => {
                for choice in &mut self.choices {
                    choice.picked = choice.recommended;
                }
            }
            Move::Up | Move::Down | Move::Next | Move::Back => {}
        }
        Step::Stay
    }
}
