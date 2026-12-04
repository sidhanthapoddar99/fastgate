//! Integration tests share a single linked harness.

#[cfg(unix)]
mod common;
#[cfg(unix)]
mod evidence;
#[cfg(unix)]
mod inputs;
mod parse;
#[cfg(unix)]
mod run;
#[cfg(unix)]
mod tsc_configs;
#[cfg(unix)]
mod unit_inputs;
