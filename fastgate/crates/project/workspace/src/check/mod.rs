//! Which native checks can run and how their declared inputs and arguments are interpreted.

pub mod paths;
pub mod tool;
pub mod unit;

pub use tool::{Discovery, Mode, Tool};
pub use unit::{ClippyOptions, Unit};
