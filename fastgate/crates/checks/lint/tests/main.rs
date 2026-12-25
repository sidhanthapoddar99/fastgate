//! Integration tests share a single linked harness.

#[cfg(unix)]
mod bun_check;
#[cfg(unix)]
mod bun_launch;
#[cfg(unix)]
mod by_file;
#[cfg(unix)]
mod common;
#[cfg(unix)]
mod evidence;
#[cfg(unix)]
mod inputs;
#[cfg(unix)]
mod program_above;
#[cfg(unix)]
mod remarks;
#[cfg(unix)]
mod report_limits;
#[cfg(unix)]
mod run;
#[cfg(unix)]
mod tsc_configs;
#[cfg(unix)]
mod unit_inputs;
