//! What the tests share: documents, and a stage that plays the whole view without a terminal.

pub(crate) mod analyses;
pub(crate) mod catalogue;
pub(crate) mod choices;
mod documents;
mod live;
mod picture;
pub(crate) mod projects;
mod screens;
mod stage;
mod story;
mod timeline;
mod tour;
mod updates;
mod window;

pub(crate) use documents::{
    blank, busy, fresh, long, opened_run, quiet, sample, story, with_run, with_running,
};
pub(crate) use screens::{committed, fits, fits_in};
pub(crate) use stage::{Stage, listed_of};
pub(crate) use story::{HARBOR, HOME, NOW, graphs};
pub(crate) use updates::{Answers, newer, placed};
