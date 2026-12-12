//! Readers of tsc's text report, oxlint's JSON and oxfmt's text.

mod oxfmt;
mod oxlint;
mod tsc;

use super::super::Read;
use crate::tool::Exit;
use fastgate_diag::findings::finding::Place;
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::{Mode, Tool};

/// The report of a JavaScript or TypeScript tool; `None` for another tool.
pub(crate) fn report(
    tool: Tool,
    mode: Mode,
    exit: Exit,
    code: i32,
    out: &Output,
    place: Place<'_>,
) -> Option<Read> {
    Some(Ok(match tool {
        Tool::Oxlint => oxlint::read(&out.stdout, place),
        Tool::Oxfmt => oxfmt::read(mode, exit, code, out, place),
        Tool::Tsc => tsc::read(&out.stdout, place),
        _ => return None,
    }))
}
