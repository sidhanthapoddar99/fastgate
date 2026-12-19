//! Readers of tsc's text report, oxlint's JSON and oxfmt's text.

mod oxfmt;
mod oxlint;
mod tsc;

use super::super::Read;
use crate::tool::Exit;
use fastgate_diag::findings::finding::Place;
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::Tool;

/// The report of a JavaScript or TypeScript tool; `None` for another tool.
pub(crate) fn report(
    tool: Tool,
    exit: Exit,
    code: i32,
    out: &Output,
    place: Place<'_>,
) -> Option<Read> {
    Some(Ok(match tool {
        Tool::Oxlint => oxlint::read(&out.stdout, place),
        Tool::Oxfmt => oxfmt::read(exit, code, out, place),
        Tool::Tsc => tsc::read(&out.stdout, place),
        Tool::BunCheck => tsc::read(&without_bundled(&out.stdout), place),
        _ => return None,
    }))
}

/// Bun lists the `lib.*.d.ts` files built into it as `bundled:///libs/…`, which are no files on
/// disk: Bun's own program, which a pass keys by its content, holds them.
pub(crate) fn without_bundled(stdout: &str) -> String {
    let lines = stdout.lines().filter(|line| !is_bundled(line));
    lines.map(|line| format!("{line}\n")).collect()
}

/// Whether a listed line names a file built into Bun.
pub(crate) fn is_bundled(line: &str) -> bool {
    line.starts_with("bundled:///")
}
