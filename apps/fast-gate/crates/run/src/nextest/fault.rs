//! The faults of a nextest target that stopped before its cases were judged, and writing its
//! files.

use super::script::Files;
use crate::contract::RunCtx;
use crate::process::Ended;
use fast_gate_diag::{Diagnostic, codes::run as code};

/// The tool could not answer its version: it is missing, or broken.
pub(super) fn no_tool(ctx: &RunCtx<'_>, exit: Option<i32>, why: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::CANNOT_START,
            format!(
                "target `{}`: `cargo nextest --version` could not be verified: {why} (run exit {exit:?}); see {}",
                ctx.target,
                ctx.launcher.log_path().display()
            ),
        )
        .next("mise install"),
    )
}

/// A step that failed to build or to list the cases.
pub(super) fn failed(ctx: &RunCtx<'_>, what: &str, exit: Option<i32>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::TARGET_FAILED,
        format!(
            "target `{}`: {what} (exit {exit:?}); see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    ))
}

/// Writes one of the target's files, or the fault that it could not be.
pub(super) fn write(
    files: &Files<'_>,
    path: &std::path::Path,
    text: &str,
) -> fast_gate_diag::Result<()> {
    files.write(path, text).map_err(|why| cannot(&why))
}

/// A file of the target's folder that could not be written, read or removed.
pub(super) fn cannot(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::CANNOT_START, why.to_owned()))
}

pub(super) fn no_report(ctx: &RunCtx<'_>, what: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_REPORT,
        format!(
            "target `{}`: {what}; see {}",
            ctx.target,
            ctx.launcher.log_path().display()
        ),
    ))
}

/// `cargo nextest list` ended other than by a build failure: the cases could not be listed.
pub(super) fn unlisted(ctx: &RunCtx<'_>, ended: &Ended) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!(
            "target `{}`: `cargo nextest list` could not list the cases (exit {:?}{}); see {}",
            ctx.target,
            ended.exit,
            if ended.killed { ", killed" } else { "" },
            ctx.launcher.log_path().display()
        ),
    ))
}
