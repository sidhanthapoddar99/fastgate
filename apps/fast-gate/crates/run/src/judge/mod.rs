//! Judging a target: [`driver`] takes any runner through its inventory, run and report, and
//! [`verdict`] turns what it reported into one status per case and per target.

pub mod driver;
pub mod verdict;
