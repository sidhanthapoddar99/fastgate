//! The fake backend, built only for tests: it runs real processes on Linux under the declared set,
//! the limits and the stop of any platform's backend, and shows faults on purpose, so the one
//! model is tested on Linux for every platform. A test selects it with
//! `FG_TEST_ISOLATION=fake:<profile>[,<fault>…]`.

mod keeper;
pub mod log;
pub mod profile;
mod refuse;
pub mod reported;
pub mod scan;
pub mod state;
pub(crate) mod unit;

pub use profile::{Driver, Fault, Profile, SELECT_ENV};

#[cfg(test)]
mod shipped;
#[cfg(test)]
mod tests;
