//! Worker limits and process containment supplied by the parity command.

use fastgate_process::process::capture::{Failed, Session};
use std::path::PathBuf;

/// The number of slots reserved for a case that starts concurrent work of its own.
pub fn test_threads() -> usize {
    std::env::var("FASTGATE_PARITY_CASE_THREADS").map_or(1, |width| {
        width
            .parse::<usize>()
            .ok()
            .filter(|&width| width != 0)
            .expect("a positive parity case worker count")
    })
}

/// Keep a capture's own cleanup guard inside the verified queue grant when running under one.
pub fn capture_session() -> Result<Session, Failed> {
    match std::env::var_os("FASTGATE_PARITY_CAPTURE_SLICE") {
        Some(slice) => Session::under(Some(&PathBuf::from(slice)), |_| Ok(())),
        None => Session::new(),
    }
}
