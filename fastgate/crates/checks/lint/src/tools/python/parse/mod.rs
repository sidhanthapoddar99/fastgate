//! Readers of Ruff's, mypy's and ty's reports: Ruff's and mypy's JSON findings with the files
//! each lists on stderr, and ty's SARIF.

mod mypy;
mod mypy_sources;
mod ruff;
mod ruff_progress;
mod ty;

use super::super::Read;
use crate::parse::Report;
use fastgate_diag::findings::finding::Place;
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::Tool;

/// The report of a Python tool; `None` for another tool.
pub(crate) fn report(tool: Tool, code: i32, out: &Output, place: Place<'_>) -> Option<Read> {
    Some(match tool {
        Tool::Ruff => ruff_report(out, place),
        Tool::Mypy => mypy_report(code, out, place),
        Tool::Ty => Ok(ty::read(out, place)),
        _ => return None,
    })
}

fn ruff_report(out: &Output, place: Place<'_>) -> Read {
    Ok(Ok(Report {
        findings: ruff::read(&out.stdout, place)?,
        sources: ruff_progress::read(&out.stderr)?,
        ..Report::default()
    }))
}

fn mypy_report(code: i32, out: &Output, place: Place<'_>) -> Read {
    let findings = mypy::read(&out.stdout, place)?;
    let inventory = mypy_sources::read(&out.stderr, findings.len(), code, place)?;
    Ok(Ok(Report {
        findings,
        sources: inventory.sources,
        dependencies: inventory.imports,
        programs: inventory.python,
        cached: inventory.cached,
        ..Report::default()
    }))
}
