//! Diagnostics as text, for a person or an agent reading stderr.

use fast_gate_diag::{Diagnostic, Severity};
use std::fmt::Write;

/// `error[FG2010]: <cause>`, then the location, the notes and the next command.
pub fn diagnostic(d: &Diagnostic) -> String {
    let kind = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    };
    let mut out = format!("{kind}[{}]: {}\n", d.code.id, d.cause);
    if let Some(loc) = &d.location {
        let _ = write!(out, "  --> {}", loc.file.display());
        if let Some(line) = loc.line {
            let _ = write!(out, ":{line}");
            if let Some(column) = loc.column {
                let _ = write!(out, ":{column}");
            }
        }
        if let Some(key) = &loc.key {
            let _ = write!(out, " ({key})");
        }
        out.push('\n');
    }
    for note in &d.notes {
        let _ = writeln!(out, "  = note: {note}");
    }
    if let Some(next) = d.next_command() {
        let _ = writeln!(out, "  hint: run {next}");
    }
    out
}

/// Prints each diagnostic to stderr and returns the exit code they make.
pub fn report(diags: &[Diagnostic]) -> u8 {
    for d in diags {
        eprint!("{}", diagnostic(d));
    }
    fast_gate_diag::exit_code(diags)
}
