//! The relay runs under the same capture supervisor as a single Studio request.

use super::{Answer, DEADLINE, LIMIT, Oracle, Output, protocol, valid_paths};
use std::path::Path;
use std::time::Duration;

mod frames;

const RELAY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/studio-oracle-relay.pl");
pub(super) const SIZE: usize = 32;

pub(super) fn run(
    oracle: &Oracle,
    studio: &Path,
    paths: &[Vec<String>],
    first: usize,
) -> Result<Vec<Answer>, protocol::Failure> {
    capture(oracle, studio, None, paths, first, DEADLINE)
        .and_then(|output| frames::parse(&output, first, paths.len()))
}

fn capture(
    oracle: &Oracle,
    studio: &Path,
    targets: Option<&Path>,
    paths: &[Vec<String>],
    first: usize,
    deadline: Duration,
) -> Result<Output, protocol::Failure> {
    let mut input = Vec::new();
    input.extend_from_slice(paths.len().to_string().as_bytes());
    input.push(0);
    for (i, case) in paths.iter().enumerate() {
        if !valid_paths(case) {
            return Err(invalid_path(first + i));
        }
        input.extend_from_slice((first + i).to_string().as_bytes());
        input.push(0);
        input.extend(super::case_input(case));
    }
    let mut command = oracle.isolated("perl");
    command.args([RELAY, super::ORACLE]).arg(studio);
    command
        .arg(first.to_string())
        .arg(paths.len().to_string())
        .arg(deadline.as_secs_f64().to_string())
        .arg(LIMIT.to_string());
    command.args(targets);
    // The relay times each request. The outer capture also limits the whole batch.
    oracle
        .capture(&command, input, first, deadline + Duration::from_secs(5))
        .map_err(protocol::Failure::Incomplete)
}

fn invalid_path(case: usize) -> protocol::Failure {
    protocol::Failure::Invalid(format!(
        "Studio oracle case {case} has an invalid input path"
    ))
}

fn incomplete(case: usize, reason: &str) -> protocol::Failure {
    protocol::Failure::Incomplete(format!("Studio oracle batch at case {case} {reason}"))
}

#[cfg(test)]
mod tests;
