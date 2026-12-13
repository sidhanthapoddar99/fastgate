//! What two of the failed runs wrote.

use super::super::STUDIO;
use super::{FRIDAY, TODAY, log_of};
use crate::LogText;
use std::path::PathBuf;

/// The logs of the two runs that met a failing `api`. Each is longer than one screen by far.
pub(crate) fn logs() -> Vec<(PathBuf, LogText)> {
    let log = |run, test: &str, line, says: &str, values: [u32; 2]| {
        let mut lines: Vec<String> = (1..4094)
            .map(|n| format!("test projects::case_{n:04} ... ok"))
            .collect();
        lines.extend([
            "test projects::list_is_sorted ... ok".into(),
            format!("test projects::{test} ... FAILED"),
            String::new(),
            format!("---- projects::{test} ----"),
            format!("thread 'projects::{test}' panicked at crates/api/tests/projects.rs:{line}:9:"),
            format!("assertion `left == right` failed: {says}"),
            format!("  left: {}", values[0]),
            format!(" right: {}", values[1]),
            "test projects::rename_keeps_id ... FAILED".into(),
        ]);
        lines.extend((lines.len()..4188).map(|n| format!("test billing::case_{n:04} ... ok")));
        let text = lines.join("\n") + "\n";
        let whole = text.len() as u64;
        (
            PathBuf::from(log_of(STUDIO, run, "api")),
            LogText { text, whole },
        )
    };
    vec![
        log(
            TODAY,
            "create_returns_201",
            118,
            "create returns 201",
            [409, 201],
        ),
        log(
            FRIDAY,
            "rename_returns_200",
            161,
            "rename returns 200",
            [404, 200],
        ),
    ]
}
