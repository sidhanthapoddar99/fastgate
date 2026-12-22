//! What the tests share: documents, and a stage that plays the whole view without a terminal.

pub(crate) mod catalogue;
pub(crate) mod choices;
mod documents;
mod live;
mod picture;
mod screens;
mod stage;
mod story;
mod timeline;
mod tour;
mod updates;
mod window;

pub(crate) use documents::{blank, busy, fresh, opened_run, sample, story};
pub(crate) use screens::{committed, fits, fits_in};
pub(crate) use stage::Stage;
pub(crate) use story::{HOME, NOW};
pub(crate) use updates::{Answers, newer, placed};
