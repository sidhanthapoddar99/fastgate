//! The rules a producer started in a Job follows: the order it is let run in, and how its tree is
//! shown retired. Only Windows runs them; they are plain functions, so tests run them everywhere.

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod census;
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod gate;
#[cfg(windows)]
pub(crate) mod telemetry;
