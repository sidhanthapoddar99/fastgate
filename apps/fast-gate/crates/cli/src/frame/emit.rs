//! Printing: text for a person, or one JSON document. Under `--json` stdout holds the document and
//! nothing else, and every diagnostic is inside it, so a reader that merges stderr into stdout still
//! gets one document that parses.

use super::spec::{Failure, Outcome};
use fast_gate_diag::{Diagnostic, codes::cli as code, render};
use serde_json::{Map, Value, json};
use std::io::{self, Write};

/// The version of the document shape. From the first published release, fields are only ever
/// added, and a removal or a renamed field raises it; before it, nothing has been published that a
/// client could depend on, so the shape may still change under 1.
pub const SCHEMA_VERSION: u32 = 1;

/// What the frame prints for one invocation.
#[derive(Debug)]
pub struct Printed {
    pub stdout: String,
    pub stderr: String,
    pub exit: u8,
}

/// The output of a finished command: `result`, for the command path `command`.
pub fn result(json: bool, command: &str, result: Result<Outcome, Failure>) -> Printed {
    match result {
        Ok(outcome) => outcome.into_output(|outcome| outcome_output(json, command, outcome)),
        Err(failure) => failed(json, command, &failure.diagnostics(), failure.exit_code()),
    }
}

/// The output of a command that stopped with these diagnostics and this exit code.
pub fn failed(json: bool, command: &str, diags: &[Diagnostic], exit: u8) -> Printed {
    if json {
        Printed {
            stdout: document(command, exit, &Map::new(), diags, &[]),
            stderr: String::new(),
            exit,
        }
    } else {
        Printed {
            stdout: String::new(),
            stderr: diags.iter().map(render::text).collect(),
            exit,
        }
    }
}

fn outcome_output(json: bool, command: &str, outcome: &Outcome) -> Printed {
    let exit = outcome.exit_code(json);
    let (text, fields, next) = outcome.parts();
    let diags = outcome.all_diagnostics(json);
    if json {
        return Printed {
            stdout: document(command, exit, fields, &diags, next),
            stderr: String::new(),
            exit,
        };
    }
    let mut stdout = text.to_owned();
    if !stdout.is_empty() && !stdout.ends_with('\n') {
        stdout.push('\n');
    }
    if exit == 0 {
        for n in next {
            stdout.push_str(&format!("next: {n}\n"));
        }
    }
    Printed {
        stdout,
        stderr: diags.iter().map(render::text).collect(),
        exit,
    }
}

/// One document: the envelope, then the command's fields.
pub fn document(
    command: &str,
    exit: u8,
    fields: &Map<String, Value>,
    diags: &[Diagnostic],
    next: &[String],
) -> String {
    let mut doc = Map::new();
    doc.insert("schema_version".into(), json!(SCHEMA_VERSION));
    doc.insert("command".into(), json!(command));
    doc.insert("ok".into(), json!(exit == 0));
    doc.insert("exit_code".into(), json!(exit));
    for (k, v) in fields {
        doc.insert(k.clone(), v.clone());
    }
    let diags: Vec<_> = diags.iter().map(render::json).collect();
    doc.insert("diagnostics".into(), json!(diags));
    doc.insert("next".into(), json!(next));
    // A `Value` with string keys always serializes; a failure here is a bug, and the panic handling
    // reports it as one.
    let mut text =
        serde_json::to_string_pretty(&Value::Object(doc)).expect("a JSON value serializes");
    text.push('\n');
    text
}

/// `fast-gate --version`: `fast-gate <version>`, or a document with the program and its version.
pub fn version(json: bool) -> Printed {
    let version = env!("CARGO_PKG_VERSION");
    let stdout = if json {
        let mut fields = Map::new();
        fields.insert("program".into(), json!("fast-gate"));
        fields.insert("version".into(), json!(version));
        document("--version", 0, &fields, &[], &[])
    } else {
        format!("fast-gate {version}\n")
    };
    Printed {
        stdout,
        stderr: String::new(),
        exit: 0,
    }
}

/// Writes the output. A closed pipe, such as `| head`, on stdout or stderr is not an error: the
/// reader chose to stop, so fast-gate ends quietly with the exit code it already decided, never a
/// panic. Any other write error exits 3 with a diagnostic on stderr. Nothing in the frame prints
/// with `print!`, which panics on a closed pipe.
pub fn write(printed: &Printed) -> u8 {
    let out = write_all(&mut io::stdout().lock(), &printed.stdout);
    let err = write_all(&mut io::stderr().lock(), &printed.stderr);
    match out.and(err) {
        Ok(()) => printed.exit,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => printed.exit,
        Err(e) => {
            let d = Diagnostic::error(&code::OUTPUT, format!("writing the output failed: {e}"));
            let _ = io::stderr().write_all(render::text(&d).as_bytes());
            d.exit_code()
        }
    }
}

fn write_all(w: &mut impl Write, text: &str) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    w.write_all(text.as_bytes())?;
    w.flush()
}
