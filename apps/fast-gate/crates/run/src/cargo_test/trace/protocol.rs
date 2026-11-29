//! Cargo and libtest protocol records before the transcript checks their order.

use super::{Mode, Program, Suite, suite};
use serde_json::Value;

pub(super) enum Event<'a> {
    Version(&'a str),
    Artifact(&'a Value),
    BuildScript,
    Built(bool),
    Marker(Program, bool),
    Open(Suite),
    Output(&'a Value),
    Close(&'a Value),
    DocClosed(&'a str),
}

pub(super) fn event<'a>(value: &'a Value, mode: &Mode) -> Result<Option<Event<'a>>, String> {
    let event = match value.get("reason").and_then(Value::as_str) {
        Some("compiler-artifact") => Event::Artifact(value),
        Some("build-finished") => Event::Built(
            value["success"]
                .as_bool()
                .ok_or("Cargo's build outcome was absent")?,
        ),
        Some("build-script-executed") => return Ok(Some(Event::BuildScript)),
        Some(_) => return Ok(None),
        None => {
            if let Some((program, selected)) = program(value)? {
                Event::Marker(program, selected)
            } else if let Some(package) = value.get("fast_gate_doctests_end") {
                Event::DocClosed(text(package)?)
            } else {
                match suite::event(value, mode)? {
                    suite::Event::Open(suite) => Event::Open(suite),
                    suite::Event::Output => Event::Output(value),
                    suite::Event::Close => Event::Close(value),
                    suite::Event::Other => return Ok(None),
                }
            }
        }
    };
    Ok(Some(event))
}

fn program(value: &Value) -> Result<Option<(Program, bool)>, String> {
    let source = if let Some(path) = value.get("fast_gate_binary") {
        Program::Binary(text(path)?.to_owned())
    } else if let Some(package) = value.get("fast_gate_doctests_disabled") {
        Program::DisabledDoc(text(package)?.to_owned())
    } else if let Some(package) = value.get("fast_gate_doctests") {
        Program::Doc(text(package)?.to_owned())
    } else {
        return Ok(None);
    };
    let selected = value["selected"]
        .as_bool()
        .ok_or("a wrapper marker had no selection")?;
    Ok(Some((source, selected)))
}

pub(super) fn package(spec: &str) -> Result<&str, String> {
    let (path, fragment) = spec
        .rsplit_once('#')
        .ok_or("Cargo sent an incomplete package ID")?;
    if let Some((name, _version)) = fragment.split_once('@') {
        return Ok(name);
    }
    path.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Cargo's package ID had no package name".into())
}

pub(super) fn text(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Cargo or its wrapper omitted a required name".into())
}
